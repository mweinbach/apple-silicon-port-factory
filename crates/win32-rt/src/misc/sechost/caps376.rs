//! Retail-verified guest-local capability checks for `sechost.dll`:
//! - `CapabilityCheck`
//! - `CapabilityCheckForSingleSessionSku`
//!
//! # Static verification summary
//! Verified via read-only `llvm-objdump`, PE export directory, and CodeView PDB
//! public symbol inspection against pinned x64 Windows retail binaries:
//! - Microsoft x64 `sechost.dll` 10.0.26100.863 (`reference-jf9r2g3g/sechost.dll`,
//!   PDB `cv-mu7nqcso/sechost.pdb`, ImageBase `0x180000000`; cross-checked with
//!   `reference-76184n9v/sechost.dll` and `reference-lz27q4uy/sechost.dll`):
//!   - `CapabilityCheck` (RVA `0x208a0`): 3-arg Win64 ABI
//!     `(TokenHandle, CapabilityName, HasCapability) -> NTSTATUS`, where
//!     `HasCapability` is a 1-byte `PBOOLEAN`. Rejects `CapabilityName == NULL`,
//!     `HasCapability == NULL`, or a `CapabilityName` without a NUL within
//!     `0x7FFF` UTF-16 code units with `STATUS_INVALID_PARAMETER` without writing
//!     `*HasCapability`. When OneCore Chambers (`ext-ms-win-security-chambers-l1-1-0`)
//!     is absent (standard desktop Windows), delegates directly to
//!     `ntdll!RtlCapabilityCheck`.
//!   - `CapabilityCheckForSingleSessionSku` (RVA `0x481c0`): 3-arg Win64 ABI
//!     `(TokenHandle, CapabilityName, HasCapability) -> NTSTATUS`. Initializes a
//!     zeroed `UNICODE_STRING`, populates it if `CapabilityName != NULL` and a
//!     NUL terminator appears within `0x7FFF` UTF-16 code units, and delegates to
//!     `ntdll!RtlCapabilityCheckForSingleSessionSku`.
//! - Microsoft x64 `ntdll.dll` (`reference-siop16uh/ntdll.dll`, ImageBase
//!   `0x180000000`):
//!   - `RtlCapabilityCheck` (RVA `0x30d10`): clears `*HasCapability = 0`, derives
//!     `(GroupSid, CapabilitySid)` via `RtlDeriveCapabilitySidsFromName`, checks
//!     `RtlIsMultiSessionSku` (single-session desktop takes the non-multi-session
//!     path), checks read-only token membership against `GroupSid`
//!     (`CTMF_INCLUDE_LPAC = 2`), `S-1-5-18` (LocalSystem, flags `0`),
//!     `S-1-5-32-544` (`BUILTIN\Administrators`, flags `0`), and `S-1-5-4`
//!     (Interactive, `CTMF_INCLUDE_LPAC = 2`). If any match, calls
//!     `RtlCheckTokenCapability(TokenHandle, CapabilitySid, HasCapability)` and,
//!     when granted for a non-admin/non-system caller, checks optional license
//!     override `Security-System-Capability-<Name>` (`"DO"` / `"IU"`).
//!   - `RtlCapabilityCheckForSingleSessionSku` (RVA `0x119580`): rejects
//!     `HasCapability == NULL` with `STATUS_INVALID_PARAMETER`; if
//!     `RtlIsMultiSessionSku()` returns `TRUE`, sets `*HasCapability = 0` and
//!     returns `STATUS_SUCCESS`; otherwise delegates to `RtlCapabilityCheck`.
//!   - `RtlCheckTokenCapability` (RVA `0x32c80`): clears `*HasCapability = 0`,
//!     validates `RtlIsCapabilitySid(CapabilitySid)` (`S-1-15-3-...`), opens
//!     effective token (`ZwOpenThreadTokenEx(..., OpenAsSelf=TRUE)` falling back
//!     to `ZwOpenProcessTokenEx` + `ZwDuplicateToken` at `SecurityImpersonation`),
//!     queries `TokenUser`, builds a `SECURITY_DESCRIPTOR` (`Owner = Group =
//!     TokenUser`, DACL granting `0x00010001` to `TokenUser` and `CapabilitySid`),
//!     and calls `ZwAccessCheck` with `DesiredAccess = 0x00010001` and
//!     `GENERIC_MAPPING { 0x20001, 0x30000, 0x20000, 0x1F0001 }`.
//!
//! # Scope and limits
//! - Strictly read-only evaluation against the guest's existing tokens, SIDs,
//!   and guest registry/license values via live `ntdll` primitives. Never adds
//!   privileges, invents token capabilities, or touches host identity.
//! - Guest tokens are standard non-AppContainer workstation tokens
//!   (`TokenIsAppContainer == 0`, `TokenCapabilities` empty, single-session SKU).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::handles::{CURRENT_PROCESS, CURRENT_THREAD};
use crate::kernel32::memory;
use crate::ntdll::{
    NtAccessCheck, NtClose, NtDuplicateToken, NtOpenProcessTokenEx, NtOpenThreadTokenEx,
    NtQueryInformationToken, NtQueryLicenseValue, RtlAddAccessAllowedAce, RtlCreateAcl,
    RtlCreateSecurityDescriptor, RtlDeriveCapabilitySidsFromName, RtlSetDaclSecurityDescriptor,
    RtlSetGroupSecurityDescriptor, RtlSetOwnerSecurityDescriptor, RtlValidSid,
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL,
    STATUS_INVALID_PARAMETER, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND,
    STATUS_SUCCESS, STATUS_UNSUCCESSFUL, UNICODE_STRING,
};
use crate::teb;
use crate::types::{err, HANDLE, LPCWSTR, NTSTATUS};
use std::ffi::c_void;
use std::ptr::null_mut;

const STATUS_NO_TOKEN: NTSTATUS = 0xC000_007Cu32 as i32;

const MAX_CAPABILITY_UNITS: usize = 0x7FFF;
const MAX_LICENSE_VALUE_BYTES: usize = 64 * 1024;

const TOKEN_DUPLICATE: u32 = 0x0002;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_IMPERSONATION: u32 = 2;
const SECURITY_IMPERSONATION: u32 = 2;

const TOKEN_INFO_USER: u32 = 1;
const TOKEN_INFO_TYPE: u32 = 8;
const TOKEN_INFO_IS_APP_CONTAINER: u32 = 29;

const CTMF_INCLUDE_APPCONTAINER: u32 = 0x1;
const CTMF_INCLUDE_LPAC: u32 = 0x2;

const ACL_REVISION: u32 = 2;
const SD_REVISION: u32 = 1;
const CAPABILITY_ACCESS_MASK: u32 = 0x0001_0001; // DELETE | 1
const REG_SZ: u32 = 1;
const KEY_QUERY_VALUE: u32 = 0x0001;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const EFFECTIVE_TOKEN_PSEUDO: HANDLE = (-6isize) as HANDLE;

const KUSER_SHARED_DATA_FLAGS_OFFSET: usize = 0x2F0;
const SHARED_DATA_MULTI_SESSION_SKU_BIT: u32 = 0x100;

const GROUP_SID_BYTES: usize = 44;
const CAPABILITY_SID_BYTES: usize = 48;
const MEMBERSHIP_ACL_BYTES: usize = 0xEC;
const CAPABILITY_ACL_BYTES: usize = 0xA0;
const TOKEN_USER_BUF_BYTES: usize = 0x58;
const PRIVILEGE_SET_BUF_BYTES: usize = 0x38;

// Exact GENERIC_MAPPING tables from retail ntdll.dll (0x175b08 and 0x175b20).
const MEMBERSHIP_GENERIC_MAPPING: [u32; 4] = [0x0002_0001, 0x0002_0000, 0x0002_0000, 0x001F_0001];
const CAPABILITY_GENERIC_MAPPING: [u32; 4] = [0x0002_0001, 0x0003_0000, 0x0002_0000, 0x001F_0001];

// Well-known SIDs in binary wire format.
// S-1-5-4 (NT AUTHORITY\INTERACTIVE)
const SID_INTERACTIVE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 4, 0, 0, 0];
// S-1-5-18 (NT AUTHORITY\SYSTEM)
const SID_LOCAL_SYSTEM: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
// S-1-5-32-544 (BUILTIN\Administrators)
const SID_ADMINISTRATORS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 0x02, 0, 0];
// S-1-5-32-583 (BUILTIN\Device Owners)
const SID_DEVICE_OWNERS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x47, 0x02, 0, 0];
// S-1-15-2-1 (APPLICATION PACKAGE AUTHORITY\ALL APPLICATION PACKAGES)
const SID_ALL_APP_PACKAGES: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 15, 2, 0, 0, 0, 1, 0, 0, 0];
// S-1-15-2-2 (APPLICATION PACKAGE AUTHORITY\ALL RESTRICTED APPLICATION PACKAGES)
const SID_ALL_RESTRICTED_APP_PACKAGES: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 15, 2, 0, 0, 0, 2, 0, 0, 0];

const LICENSE_PREFIX: &str = "Security-System-Capability-";
const ADMIN_CAPABILITIES_SUBKEY: &str = r"Software\Microsoft\SecurityManager\AdminCapabilities";

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn capture() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                NtClose(self.0);
            }
        }
    }
}

enum TokenRef {
    Owned(OwnedHandle),
    Borrowed(HANDLE),
}

impl TokenRef {
    fn handle(&self) -> HANDLE {
        match self {
            Self::Owned(h) => h.0,
            Self::Borrowed(h) => *h,
        }
    }
}

#[repr(C, align(8))]
struct AlignedBuf<const N: usize>([u8; N]);

impl<const N: usize> AlignedBuf<N> {
    const fn zeroed() -> Self {
        Self([0u8; N])
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }
}

unsafe fn is_multi_session_sku() -> bool {
    let page = teb::kuser_shadow_page();
    if page.is_null() {
        return false;
    }
    let flags = page
        .add(KUSER_SHARED_DATA_FLAGS_OFFSET)
        .cast::<u32>()
        .read_unaligned();
    flags & SHARED_DATA_MULTI_SESSION_SKU_BIT != 0
}

fn is_capability_sid(sid: &[u8]) -> bool {
    sid.len() >= 12
        && sid[0] == 1
        && sid[1] >= 2
        && sid[2..8] == [0, 0, 0, 0, 0, 15]
        && u32::from_le_bytes([sid[8], sid[9], sid[10], sid[11]]) == 3
}

unsafe fn write_boolean(dst: *mut u8, value: bool) -> Result<(), NTSTATUS> {
    if !memory::guest_io_accessible(dst as usize, 1, true) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    memory::write_guest_io_bytes(dst, &[u8::from(value)]).map_err(|_| STATUS_ACCESS_VIOLATION)
}

unsafe fn open_effective_token(token: HANDLE, open_as_self: bool) -> Result<TokenRef, NTSTATUS> {
    if token.is_null() || token == EFFECTIVE_TOKEN_PSEUDO {
        let mut h: HANDLE = null_mut();
        let as_self = u8::from(open_as_self || token == EFFECTIVE_TOKEN_PSEUDO);
        let st = NtOpenThreadTokenEx(CURRENT_THREAD, TOKEN_QUERY, as_self, 0, &mut h);
        if st == STATUS_SUCCESS {
            return Ok(TokenRef::Owned(OwnedHandle(h)));
        }
        if st != STATUS_NO_TOKEN {
            return Err(st);
        }
        let mut proc_raw: HANDLE = null_mut();
        let st = NtOpenProcessTokenEx(
            CURRENT_PROCESS,
            TOKEN_DUPLICATE | TOKEN_QUERY,
            0,
            &mut proc_raw,
        );
        if st < 0 {
            return Err(st);
        }
        let proc_token = OwnedHandle(proc_raw);
        let mut sqos = AlignedBuf::<12>::zeroed();
        sqos.0[0..4].copy_from_slice(&12u32.to_le_bytes());
        sqos.0[4..8].copy_from_slice(&SECURITY_IMPERSONATION.to_le_bytes());
        sqos.0[8] = 1; // SECURITY_DYNAMIC_TRACKING
        sqos.0[9] = 0; // EffectiveOnly = FALSE

        let mut oa = AlignedBuf::<48>::zeroed();
        oa.0[0..4].copy_from_slice(&48u32.to_le_bytes());
        oa.0[40..48].copy_from_slice(&(sqos.as_ptr() as usize).to_le_bytes());

        let mut imp_raw: HANDLE = null_mut();
        let st = NtDuplicateToken(
            proc_token.0,
            TOKEN_QUERY,
            oa.as_ptr(),
            0,
            TOKEN_IMPERSONATION,
            &mut imp_raw,
        );
        drop(proc_token);
        if st < 0 {
            return Err(st);
        }
        return Ok(TokenRef::Owned(OwnedHandle(imp_raw)));
    }

    // Validate handle type and TOKEN_QUERY access before NtAccessCheck so
    // non-token handles report STATUS_OBJECT_TYPE_MISMATCH and anonymous
    // thread pseudo-tokens report STATUS_CANT_OPEN_ANONYMOUS.
    let mut token_type = 0u32;
    let mut returned = 0u32;
    let st = NtQueryInformationToken(
        token,
        TOKEN_INFO_TYPE,
        (&mut token_type as *mut u32).cast(),
        4,
        &mut returned,
    );
    if st < 0 {
        return Err(st);
    }
    Ok(TokenRef::Borrowed(token))
}

unsafe fn rtl_check_token_membership_ex(
    token: HANDLE,
    sid: &[u8],
    flags: u32,
) -> Result<bool, NTSTATUS> {
    if flags & !(CTMF_INCLUDE_APPCONTAINER | CTMF_INCLUDE_LPAC) != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if sid.len() < 8 || RtlValidSid(sid.as_ptr()) == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let effective = open_effective_token(token, false)?;

    let mut sd = AlignedBuf::<40>::zeroed();
    let mut acl = AlignedBuf::<MEMBERSHIP_ACL_BYTES>::zeroed();
    let st = RtlCreateSecurityDescriptor(sd.as_mut_ptr(), SD_REVISION);
    if st < 0 {
        return Err(st);
    }
    let st = RtlSetOwnerSecurityDescriptor(sd.as_mut_ptr(), sid.as_ptr(), 0);
    if st < 0 {
        return Err(st);
    }
    let st = RtlSetGroupSecurityDescriptor(sd.as_mut_ptr(), sid.as_ptr(), 0);
    if st < 0 {
        return Err(st);
    }
    let st = RtlCreateAcl(acl.as_mut_ptr(), MEMBERSHIP_ACL_BYTES as u32, ACL_REVISION);
    if st < 0 {
        return Err(st);
    }
    let st = RtlAddAccessAllowedAce(acl.as_mut_ptr(), ACL_REVISION, 1, sid.as_ptr());
    if st < 0 {
        return Err(st);
    }
    if flags & (CTMF_INCLUDE_APPCONTAINER | CTMF_INCLUDE_LPAC) != 0 {
        let st = RtlAddAccessAllowedAce(
            acl.as_mut_ptr(),
            ACL_REVISION,
            1,
            SID_ALL_APP_PACKAGES.as_ptr(),
        );
        if st < 0 {
            return Err(st);
        }
    }
    if flags & CTMF_INCLUDE_LPAC != 0 {
        let st = RtlAddAccessAllowedAce(
            acl.as_mut_ptr(),
            ACL_REVISION,
            1,
            SID_ALL_RESTRICTED_APP_PACKAGES.as_ptr(),
        );
        if st < 0 {
            return Err(st);
        }
    }
    let st = RtlSetDaclSecurityDescriptor(sd.as_mut_ptr(), 1, acl.as_ptr(), 0);
    if st < 0 {
        return Err(st);
    }

    let mut privs = AlignedBuf::<PRIVILEGE_SET_BUF_BYTES>::zeroed();
    let mut priv_len = PRIVILEGE_SET_BUF_BYTES as u32;
    let mut granted = 0u32;
    let mut access_status: NTSTATUS = 0;
    let st = NtAccessCheck(
        sd.as_ptr(),
        effective.handle(),
        1,
        MEMBERSHIP_GENERIC_MAPPING.as_ptr().cast(),
        privs.as_mut_ptr(),
        &mut priv_len,
        &mut granted,
        &mut access_status,
    );
    if st < 0 {
        return Err(st);
    }
    if access_status == STATUS_SUCCESS {
        Ok(granted == 1)
    } else if access_status == STATUS_ACCESS_DENIED {
        Ok(false)
    } else {
        Err(access_status)
    }
}

unsafe fn rtl_check_token_capability(token: HANDLE, cap_sid: &[u8]) -> Result<bool, NTSTATUS> {
    if !is_capability_sid(cap_sid) || RtlValidSid(cap_sid.as_ptr()) == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let effective = open_effective_token(token, true)?;

    let mut user_buf = AlignedBuf::<TOKEN_USER_BUF_BYTES>::zeroed();
    let mut returned = 0u32;
    let st = NtQueryInformationToken(
        effective.handle(),
        TOKEN_INFO_USER,
        user_buf.as_mut_ptr(),
        TOKEN_USER_BUF_BYTES as u32,
        &mut returned,
    );
    if st < 0 {
        return Err(st);
    }
    let user_sid_ptr = usize::from_le_bytes(user_buf.0[0..8].try_into().unwrap()) as *const u8;
    if user_sid_ptr.is_null() || RtlValidSid(user_sid_ptr) == 0 {
        return Err(STATUS_UNSUCCESSFUL);
    }

    let mut sd = AlignedBuf::<40>::zeroed();
    let mut acl = AlignedBuf::<CAPABILITY_ACL_BYTES>::zeroed();
    let st = RtlCreateSecurityDescriptor(sd.as_mut_ptr(), SD_REVISION);
    if st < 0 {
        return Err(st);
    }
    let st = RtlSetOwnerSecurityDescriptor(sd.as_mut_ptr(), user_sid_ptr, 0);
    if st < 0 {
        return Err(st);
    }
    let st = RtlSetGroupSecurityDescriptor(sd.as_mut_ptr(), user_sid_ptr, 0);
    if st < 0 {
        return Err(st);
    }
    let st = RtlCreateAcl(acl.as_mut_ptr(), CAPABILITY_ACL_BYTES as u32, ACL_REVISION);
    if st < 0 {
        return Err(st);
    }
    let st = RtlAddAccessAllowedAce(
        acl.as_mut_ptr(),
        ACL_REVISION,
        CAPABILITY_ACCESS_MASK,
        user_sid_ptr,
    );
    if st < 0 {
        return Err(st);
    }
    let st = RtlAddAccessAllowedAce(
        acl.as_mut_ptr(),
        ACL_REVISION,
        CAPABILITY_ACCESS_MASK,
        cap_sid.as_ptr(),
    );
    if st < 0 {
        return Err(st);
    }
    let st = RtlSetDaclSecurityDescriptor(sd.as_mut_ptr(), 1, acl.as_ptr(), 0);
    if st < 0 {
        return Err(st);
    }

    let mut privs = AlignedBuf::<PRIVILEGE_SET_BUF_BYTES>::zeroed();
    let mut priv_len = PRIVILEGE_SET_BUF_BYTES as u32;
    let mut granted = 0u32;
    let mut access_status: NTSTATUS = 0;
    let st = NtAccessCheck(
        sd.as_ptr(),
        effective.handle(),
        CAPABILITY_ACCESS_MASK,
        CAPABILITY_GENERIC_MAPPING.as_ptr().cast(),
        privs.as_mut_ptr(),
        &mut priv_len,
        &mut granted,
        &mut access_status,
    );
    if st < 0 {
        return Err(st);
    }
    Ok(access_status == STATUS_SUCCESS && granted == CAPABILITY_ACCESS_MASK)
}

unsafe fn is_app_container(token: HANDLE) -> Result<bool, NTSTATUS> {
    let effective = open_effective_token(token, true)?;
    let mut value = 0u32;
    let mut returned = 0u32;
    let st = NtQueryInformationToken(
        effective.handle(),
        TOKEN_INFO_IS_APP_CONTAINER,
        (&mut value as *mut u32).cast(),
        4,
        &mut returned,
    );
    if st < 0 {
        return Err(st);
    }
    Ok(value != 0)
}

unsafe fn is_multi_session_admin_capability(name_bytes: &[u8]) -> bool {
    let subkey: Vec<u16> = ADMIN_CAPABILITIES_SUBKEY
        .encode_utf16()
        .chain([0])
        .collect();
    let mut key: HANDLE = null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut key,
    ) != 0
    {
        return false;
    }
    let mut value_name: Vec<u16> = name_bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    value_name.push(0);
    let mut ty = 0u32;
    let mut size = 0u32;
    let rc = RegQueryValueExW(
        key,
        value_name.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut size,
    );
    RegCloseKey(key);
    rc == 0 || rc == err::ERROR_MORE_DATA
}

unsafe fn check_license_override(token: HANDLE, name_bytes: &[u8]) -> Result<bool, NTSTATUS> {
    let mut units: Vec<u16> = LICENSE_PREFIX.encode_utf16().collect();
    for pair in name_bytes.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    // Validate UTF-16 scalar sequences so unpaired surrogates cannot spuriously
    // fail a missing-key lookup in NtQueryLicenseValue.
    if char::decode_utf16(units.iter().copied()).any(|r| r.is_err()) {
        return Ok(true);
    }
    let byte_len = units.len().saturating_mul(2);
    if byte_len > u16::MAX as usize - 2 {
        return Ok(true);
    }
    units.push(0);
    let us = UNICODE_STRING {
        len: byte_len as u16,
        max: (byte_len + 2) as u16,
        buf: units.as_mut_ptr(),
    };

    let mut val_type = 0u32;
    let mut needed = 0u32;
    let st = NtQueryLicenseValue(&us, &mut val_type, null_mut(), 0, &mut needed);
    if matches!(
        st,
        STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND
    ) {
        return Ok(true);
    }
    let mut raw = Vec::new();
    if st == STATUS_BUFFER_TOO_SMALL {
        let len = needed as usize;
        if len > MAX_LICENSE_VALUE_BYTES {
            return Err(STATUS_UNSUCCESSFUL);
        }
        raw.resize(len, 0);
        let st2 = NtQueryLicenseValue(
            &us,
            &mut val_type,
            raw.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        );
        if st2 < 0 {
            return Err(st2);
        }
        raw.truncate(needed as usize);
    } else if st < 0 {
        return Err(st);
    }

    if val_type != REG_SZ || raw.len() < 2 || raw.len() & 1 != 0 {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let mut policy_units = Vec::with_capacity(raw.len() / 2);
    for pair in raw.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            break;
        }
        policy_units.push(u);
    }

    const DO_POLICY: [u16; 2] = [b'D' as u16, b'O' as u16];
    const IU_POLICY: [u16; 2] = [b'I' as u16, b'U' as u16];

    let target_sid: &[u8] = if policy_units == DO_POLICY {
        &SID_DEVICE_OWNERS
    } else if policy_units == IU_POLICY {
        &SID_INTERACTIVE
    } else {
        return Err(STATUS_UNSUCCESSFUL);
    };

    if !rtl_check_token_membership_ex(token, target_sid, CTMF_INCLUDE_LPAC)? {
        return Ok(false);
    }
    is_app_container(token)
}

unsafe fn rtl_capability_check(
    token: HANDLE,
    name_bytes: &[u8],
    has_capability: *mut u8,
) -> NTSTATUS {
    if let Err(st) = write_boolean(has_capability, false) {
        return st;
    }

    let mut group_sid = AlignedBuf::<GROUP_SID_BYTES>::zeroed();
    let mut cap_sid = AlignedBuf::<CAPABILITY_SID_BYTES>::zeroed();
    let mut name_units: Vec<u16> = name_bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let us = UNICODE_STRING {
        len: (name_units.len() * 2) as u16,
        max: (name_units.len() * 2) as u16,
        buf: if name_units.is_empty() {
            null_mut()
        } else {
            name_units.as_mut_ptr()
        },
    };
    let st = RtlDeriveCapabilitySidsFromName(&us, group_sid.as_mut_ptr(), cap_sid.as_mut_ptr());
    if st < 0 {
        return st;
    }

    let mut is_system = false;
    let mut is_admin = false;
    let eligible = if is_multi_session_sku() && is_multi_session_admin_capability(name_bytes) {
        match rtl_check_token_membership_ex(token, &SID_LOCAL_SYSTEM, 0) {
            Ok(true) => {
                is_system = true;
                true
            }
            Ok(false) => match rtl_check_token_membership_ex(token, &SID_ADMINISTRATORS, 0) {
                Ok(v) => {
                    is_admin = v;
                    v
                }
                Err(e) => return e,
            },
            Err(e) => return e,
        }
    } else {
        match rtl_check_token_membership_ex(token, &group_sid.0, CTMF_INCLUDE_LPAC) {
            Ok(true) => true,
            Ok(false) => match rtl_check_token_membership_ex(token, &SID_LOCAL_SYSTEM, 0) {
                Ok(true) => {
                    is_system = true;
                    true
                }
                Ok(false) => match rtl_check_token_membership_ex(token, &SID_ADMINISTRATORS, 0) {
                    Ok(true) => {
                        is_admin = true;
                        true
                    }
                    Ok(false) => {
                        match rtl_check_token_membership_ex(
                            token,
                            &SID_INTERACTIVE,
                            CTMF_INCLUDE_LPAC,
                        ) {
                            Ok(v) => v,
                            Err(e) => return e,
                        }
                    }
                    Err(e) => return e,
                },
                Err(e) => return e,
            },
            Err(e) => return e,
        }
    };

    if !eligible {
        return STATUS_SUCCESS;
    }

    let cap_len = 8 + (cap_sid.0[1] as usize) * 4;
    let granted =
        match rtl_check_token_capability(token, &cap_sid.0[..cap_len.min(CAPABILITY_SID_BYTES)]) {
            Ok(v) => v,
            Err(e) => return e,
        };
    if !granted {
        return STATUS_SUCCESS;
    }

    if !is_admin && !is_system {
        match check_license_override(token, name_bytes) {
            Ok(true) => {}
            Ok(false) => return STATUS_SUCCESS,
            Err(e) => return e,
        }
    }

    match write_boolean(has_capability, true) {
        Ok(()) => STATUS_SUCCESS,
        Err(e) => e,
    }
}

/// `NTSTATUS CapabilityCheck(HANDLE TokenHandle, PCWSTR CapabilityName, PBOOLEAN HasCapability)`
/// (retail `sechost.dll` RVA `0x208a0`).
pub unsafe extern "win64" fn CapabilityCheck(
    token: HANDLE,
    capability_name: LPCWSTR,
    has_capability: *mut u8,
) -> NTSTATUS {
    let _guard = LastErrorGuard::capture();
    if capability_name.is_null() || has_capability.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let name_bytes =
        match memory::read_terminated_bytes::<2>(capability_name as usize, MAX_CAPABILITY_UNITS) {
            Ok(bytes) => bytes,
            Err(err::ERROR_INSUFFICIENT_BUFFER) => return STATUS_INVALID_PARAMETER,
            Err(_) => return STATUS_ACCESS_VIOLATION,
        };
    if !memory::guest_io_accessible(has_capability as usize, 1, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    rtl_capability_check(token, &name_bytes, has_capability)
}

/// `NTSTATUS CapabilityCheckForSingleSessionSku(HANDLE TokenHandle, PCWSTR CapabilityName, PBOOLEAN HasCapability)`
/// (retail `sechost.dll` RVA `0x481c0`).
pub unsafe extern "win64" fn CapabilityCheckForSingleSessionSku(
    token: HANDLE,
    capability_name: LPCWSTR,
    has_capability: *mut u8,
) -> NTSTATUS {
    let _guard = LastErrorGuard::capture();
    let name_bytes = if capability_name.is_null() {
        Vec::new()
    } else {
        match memory::read_terminated_bytes::<2>(capability_name as usize, MAX_CAPABILITY_UNITS) {
            Ok(bytes) => bytes,
            // Retail sechost.dll (0x481f4) leaves the stack UNICODE_STRING zeroed
            // when no NUL terminator appears within 0x7FFF WCHARs.
            Err(err::ERROR_INSUFFICIENT_BUFFER) => Vec::new(),
            Err(_) => return STATUS_ACCESS_VIOLATION,
        }
    };
    if has_capability.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(has_capability as usize, 1, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    if is_multi_session_sku() {
        return match write_boolean(has_capability, false) {
            Ok(()) => STATUS_SUCCESS,
            Err(e) => e,
        };
    }
    rtl_capability_check(token, &name_bytes, has_capability)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        token_user_sid, CreateRestrictedToken, DuplicateTokenEx, ImpersonateAnonymousToken,
        ImpersonateSelf, OpenProcessToken, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW,
        RevertToSelf, SetThreadToken,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads::CreateEventW;
    use crate::ntdll::{STATUS_INVALID_HANDLE, STATUS_OBJECT_TYPE_MISMATCH};
    use std::ptr::null;

    const STATUS_NO_IMPERSONATION_TOKEN: NTSTATUS = 0xC000_005Cu32 as i32;
    const STATUS_BAD_IMPERSONATION_LEVEL: NTSTATUS = 0xC000_00A5u32 as i32;
    const STATUS_CANT_OPEN_ANONYMOUS: NTSTATUS = 0xC000_00A6u32 as i32;
    const TOKEN_ALL_ACCESS: u32 = 0x000F_01FF;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;
    const KEY_SET_VALUE: u32 = 0x0002;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn sid_and_attrs(sids: &[&[u8]]) -> Vec<u8> {
        let mut out = vec![0u8; sids.len() * 16];
        for (i, sid) in sids.iter().enumerate() {
            out[i * 16..i * 16 + 8].copy_from_slice(&(sid.as_ptr() as usize).to_le_bytes());
        }
        out
    }

    struct RevertGuard;
    impl Drop for RevertGuard {
        fn drop(&mut self) {
            unsafe {
                RevertToSelf();
            }
        }
    }

    unsafe fn dup_imp(primary: HANDLE, access: u32, level: u32) -> OwnedHandle {
        let mut out: HANDLE = null_mut();
        assert_ne!(
            DuplicateTokenEx(
                primary,
                access,
                null_mut(),
                level,
                TOKEN_IMPERSONATION,
                &mut out
            ),
            0
        );
        OwnedHandle(out)
    }

    #[test]
    fn capability_check_abi_and_positive_effective_and_impersonation_tokens() {
        let check_fn: unsafe extern "win64" fn(HANDLE, LPCWSTR, *mut u8) -> NTSTATUS =
            CapabilityCheck;
        let single_fn: unsafe extern "win64" fn(HANDLE, LPCWSTR, *mut u8) -> NTSTATUS =
            CapabilityCheckForSingleSessionSku;

        unsafe {
            let saved = 0x1357u32;
            teb::set_last_error(saved);

            // Odd-aligned UTF-16 input and 1-byte BOOLEAN output flanked by sentinels.
            let mut name_buf = vec![0xA5u8];
            name_buf.extend(
                "InTeRnEtClIeNt"
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes),
            );
            let mut out_slot = [0xA5u8; 3];
            assert_eq!(
                check_fn(
                    null_mut(),
                    name_buf.as_ptr().add(1).cast(),
                    out_slot.as_mut_ptr().add(1),
                ),
                STATUS_SUCCESS
            );
            assert_eq!(out_slot, [0xA5, 1, 0xA5]);
            assert_eq!(teb::last_error(), saved);

            // Hashed capability name and single-session SKU entry point.
            let hashed = wide_z("lpacServicesManagement");
            out_slot = [0x5Au8; 3];
            assert_eq!(
                single_fn(null_mut(), hashed.as_ptr(), out_slot.as_mut_ptr().add(1)),
                STATUS_SUCCESS
            );
            assert_eq!(out_slot, [0x5A, 1, 0x5A]);

            // Single-session SKU accepts NULL CapabilityName as empty UNICODE_STRING.
            let mut has = 0u8;
            assert_eq!(single_fn(null_mut(), null(), &mut has), STATUS_SUCCESS);
            assert_eq!(has, 1);

            // GetCurrentThreadEffectiveToken (-6) pseudo-handle works directly.
            has = 0;
            assert_eq!(
                check_fn(EFFECTIVE_TOKEN_PSEUDO, hashed.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 1);

            // Explicit impersonation tokens at Identification/Impersonation/Delegation succeed.
            let mut primary_raw: HANDLE = null_mut();
            assert_ne!(
                OpenProcessToken(CURRENT_PROCESS, TOKEN_ALL_ACCESS, &mut primary_raw),
                0
            );
            let primary = OwnedHandle(primary_raw);
            for level in [1u32, 2, 3] {
                let imp = dup_imp(primary.0, TOKEN_QUERY, level);
                has = 0;
                assert_eq!(check_fn(imp.0, hashed.as_ptr(), &mut has), STATUS_SUCCESS);
                assert_eq!(has, 1);
                has = 0;
                assert_eq!(single_fn(imp.0, hashed.as_ptr(), &mut has), STATUS_SUCCESS);
                assert_eq!(has, 1);
            }
            assert_eq!(teb::last_error(), saved);
        }
    }

    #[test]
    fn capability_check_negative_restricted_tokens_and_impersonation() {
        unsafe {
            let mut primary_raw: HANDLE = null_mut();
            assert_ne!(
                OpenProcessToken(CURRENT_PROCESS, TOKEN_ALL_ACCESS, &mut primary_raw),
                0
            );
            let primary = OwnedHandle(primary_raw);
            let user_sid = token_user_sid();
            let cap = wide_z("internetClient");

            // 1) Disable S-1-5-4 (Interactive) -> fails membership before RtlCheckTokenCapability.
            let disable_interactive = sid_and_attrs(&[&SID_INTERACTIVE]);
            let mut r1_raw: HANDLE = null_mut();
            assert_ne!(
                CreateRestrictedToken(
                    primary.0,
                    0,
                    1,
                    disable_interactive.as_ptr(),
                    0,
                    null(),
                    0,
                    null(),
                    &mut r1_raw,
                ),
                0
            );
            let r1_primary = OwnedHandle(r1_raw);
            let r1_imp = dup_imp(r1_primary.0, TOKEN_ALL_ACCESS, SECURITY_IMPERSONATION);

            let mut has = 0xCCu8;
            assert_eq!(
                CapabilityCheck(r1_imp.0, cap.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 0);
            has = 0xCC;
            assert_eq!(
                CapabilityCheckForSingleSessionSku(r1_imp.0, cap.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 0);

            // Impersonating the restricted token makes NULL and -5 report FALSE.
            {
                let _revert = RevertGuard;
                assert_ne!(SetThreadToken(null(), r1_imp.0), 0);
                has = 0xCC;
                assert_eq!(
                    CapabilityCheck(null_mut(), cap.as_ptr(), &mut has),
                    STATUS_SUCCESS
                );
                assert_eq!(has, 0);
                has = 0xCC;
                assert_eq!(
                    CapabilityCheck((-5isize) as HANDLE, cap.as_ptr(), &mut has),
                    STATUS_SUCCESS
                );
                assert_eq!(has, 0);
            }
            has = 0;
            assert_eq!(
                CapabilityCheck(null_mut(), cap.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 1);

            // 2) Disable TokenUser while keeping S-1-5-4 -> enters RtlCheckTokenCapability and denies.
            let disable_user = sid_and_attrs(&[user_sid.as_slice()]);
            let mut r2_raw: HANDLE = null_mut();
            assert_ne!(
                CreateRestrictedToken(
                    primary.0,
                    0,
                    1,
                    disable_user.as_ptr(),
                    0,
                    null(),
                    0,
                    null(),
                    &mut r2_raw,
                ),
                0
            );
            let r2_imp = dup_imp(OwnedHandle(r2_raw).0, TOKEN_QUERY, SECURITY_IMPERSONATION);
            has = 0xCC;
            assert_eq!(
                CapabilityCheck(r2_imp.0, cap.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 0);

            // 3) Restricting SIDs = [S-1-5-4] (without TokenUser) -> denied in RtlCheckTokenCapability.
            let only_interactive = sid_and_attrs(&[&SID_INTERACTIVE]);
            let mut r3_raw: HANDLE = null_mut();
            assert_ne!(
                CreateRestrictedToken(
                    primary.0,
                    0,
                    0,
                    null(),
                    0,
                    null(),
                    1,
                    only_interactive.as_ptr(),
                    &mut r3_raw,
                ),
                0
            );
            let r3_imp = dup_imp(OwnedHandle(r3_raw).0, TOKEN_QUERY, SECURITY_IMPERSONATION);
            has = 0xCC;
            assert_eq!(
                CapabilityCheck(r3_imp.0, cap.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 0);

            // 4) WRITE_RESTRICTED with [S-1-5-4] -> denied because capability check requires DELETE|1.
            let mut r4_raw: HANDLE = null_mut();
            assert_ne!(
                CreateRestrictedToken(
                    primary.0,
                    8, // WRITE_RESTRICTED
                    0,
                    null(),
                    0,
                    null(),
                    1,
                    only_interactive.as_ptr(),
                    &mut r4_raw,
                ),
                0
            );
            let r4_imp = dup_imp(OwnedHandle(r4_raw).0, TOKEN_QUERY, SECURITY_IMPERSONATION);
            has = 0xCC;
            assert_eq!(
                CapabilityCheck(r4_imp.0, cap.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 0);

            // 5) Restricting SIDs = [S-1-5-4, TokenUser] -> both membership and capability check pass.
            let both = sid_and_attrs(&[&SID_INTERACTIVE, user_sid.as_slice()]);
            let mut r5_raw: HANDLE = null_mut();
            assert_ne!(
                CreateRestrictedToken(
                    primary.0,
                    0,
                    0,
                    null(),
                    0,
                    null(),
                    2,
                    both.as_ptr(),
                    &mut r5_raw,
                ),
                0
            );
            let r5_imp = dup_imp(OwnedHandle(r5_raw).0, TOKEN_QUERY, SECURITY_IMPERSONATION);
            has = 0;
            assert_eq!(
                CapabilityCheck(r5_imp.0, cap.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 1);
        }
    }

    #[test]
    fn capability_check_token_errors_and_license_override() {
        unsafe {
            let cap = wide_z("internetClient");
            let mut primary_raw: HANDLE = null_mut();
            assert_ne!(
                OpenProcessToken(CURRENT_PROCESS, TOKEN_ALL_ACCESS, &mut primary_raw),
                0
            );
            let primary = OwnedHandle(primary_raw);

            // Primary token and -4 fail with STATUS_NO_IMPERSONATION_TOKEN and clear *HasCapability.
            let mut has = 0xAAu8;
            assert_eq!(
                CapabilityCheck(primary.0, cap.as_ptr(), &mut has),
                STATUS_NO_IMPERSONATION_TOKEN
            );
            assert_eq!(has, 0);
            has = 0xAA;
            assert_eq!(
                CapabilityCheck((-4isize) as HANDLE, cap.as_ptr(), &mut has),
                STATUS_NO_IMPERSONATION_TOKEN
            );
            assert_eq!(has, 0);

            // -5 when not impersonating -> STATUS_NO_TOKEN.
            has = 0xAA;
            assert_eq!(
                CapabilityCheck((-5isize) as HANDLE, cap.as_ptr(), &mut has),
                STATUS_NO_TOKEN
            );
            assert_eq!(has, 0);

            // SecurityAnonymous explicit handle -> STATUS_BAD_IMPERSONATION_LEVEL.
            let anon = dup_imp(primary.0, TOKEN_QUERY, 0);
            has = 0xAA;
            assert_eq!(
                CapabilityCheck(anon.0, cap.as_ptr(), &mut has),
                STATUS_BAD_IMPERSONATION_LEVEL
            );
            assert_eq!(has, 0);

            // Handle without TOKEN_QUERY -> STATUS_ACCESS_DENIED.
            let no_query = dup_imp(primary.0, TOKEN_DUPLICATE, SECURITY_IMPERSONATION);
            has = 0xAA;
            assert_eq!(
                CapabilityCheck(no_query.0, cap.as_ptr(), &mut has),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(has, 0);

            // Non-token handle -> STATUS_OBJECT_TYPE_MISMATCH; invalid -> STATUS_INVALID_HANDLE.
            let ev = OwnedHandle(CreateEventW(null_mut(), 0, 0, null()));
            assert!(!ev.0.is_null());
            has = 0xAA;
            assert_eq!(
                CapabilityCheck(ev.0, cap.as_ptr(), &mut has),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(has, 0);
            has = 0xAA;
            assert_eq!(
                CapabilityCheck(0xDEADusize as HANDLE, cap.as_ptr(), &mut has),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(has, 0);

            // Anonymous thread impersonation -> STATUS_CANT_OPEN_ANONYMOUS.
            {
                let _revert = RevertGuard;
                assert_ne!(ImpersonateAnonymousToken(CURRENT_THREAD), 0);
                has = 0xAA;
                assert_eq!(
                    CapabilityCheck(null_mut(), cap.as_ptr(), &mut has),
                    STATUS_CANT_OPEN_ANONYMOUS
                );
                assert_eq!(has, 0);
            }

            // SecurityIdentification thread impersonation -> STATUS_BAD_IMPERSONATION_LEVEL on NULL.
            {
                let _revert = RevertGuard;
                assert_ne!(ImpersonateSelf(1), 0);
                has = 0xAA;
                assert_eq!(
                    CapabilityCheck(null_mut(), cap.as_ptr(), &mut has),
                    STATUS_BAD_IMPERSONATION_LEVEL
                );
                assert_eq!(has, 0);
            }

            // Guest license override: Security-System-Capability-<Name> = "IU" / "DO" / invalid.
            let subkey = wide_z(r"Software\Wine\LicenseInformation");
            let mut key_raw: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_QUERY_VALUE | KEY_SET_VALUE,
                    null_mut(),
                    &mut key_raw,
                    &mut disp,
                ),
                0
            );
            let lic_val_name = wide_z("Security-System-Capability-UnitCaps376Policy");
            let test_cap = wide_z("UnitCaps376Policy");
            let iu_bytes: Vec<u8> = wide_z("IU")
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            let bad_bytes: Vec<u8> = wide_z("NOPE")
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();

            assert_eq!(
                RegSetValueExW(
                    key_raw,
                    lic_val_name.as_ptr(),
                    0,
                    REG_SZ,
                    iu_bytes.as_ptr(),
                    iu_bytes.len() as u32,
                ),
                0
            );
            has = 0xAA;
            assert_eq!(
                CapabilityCheck(null_mut(), test_cap.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 0);

            assert_eq!(
                RegSetValueExW(
                    key_raw,
                    lic_val_name.as_ptr(),
                    0,
                    REG_SZ,
                    bad_bytes.as_ptr(),
                    bad_bytes.len() as u32,
                ),
                0
            );
            has = 0xAA;
            assert_eq!(
                CapabilityCheck(null_mut(), test_cap.as_ptr(), &mut has),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(has, 0);

            let _ = RegDeleteValueW(key_raw, lic_val_name.as_ptr());
            let _ = RegCloseKey(key_raw);

            has = 0;
            assert_eq!(
                CapabilityCheck(null_mut(), test_cap.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 1);
        }
    }

    #[test]
    fn capability_check_bounds_and_guard_pages() {
        unsafe {
            let cap = wide_z("internetClient");
            let mut canary = 0x7Eu8;
            assert_eq!(
                CapabilityCheck(null_mut(), null(), &mut canary),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(canary, 0x7E);
            assert_eq!(
                CapabilityCheck(null_mut(), cap.as_ptr(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                CapabilityCheckForSingleSessionSku(null_mut(), cap.as_ptr(), null_mut()),
                STATUS_INVALID_PARAMETER
            );

            // Over-length string (0x7FFF non-NUL WCHARs + NUL): CapabilityCheck rejects without
            // modifying *HasCapability; SingleSessionSku falls back to empty UNICODE_STRING.
            let mut too_long = vec![b'a' as u16; MAX_CAPABILITY_UNITS];
            too_long.push(0);
            canary = 0x7E;
            assert_eq!(
                CapabilityCheck(null_mut(), too_long.as_ptr(), &mut canary),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(canary, 0x7E);
            let mut has = 0u8;
            assert_eq!(
                CapabilityCheckForSingleSessionSku(null_mut(), too_long.as_ptr(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 1);

            // 0x4000-stride guard pages for PAGE_NOACCESS / PAGE_READONLY and boundary straddling.
            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 3,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let page1 = region.add(PAGE_STRIDE);
            let page2 = region.add(PAGE_STRIDE * 2);
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(page1.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                0
            );
            assert_ne!(
                VirtualProtect(page2.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );

            // Inaccessible name -> STATUS_ACCESS_VIOLATION, output untouched.
            canary = 0x6Du8;
            assert_eq!(
                CapabilityCheck(null_mut(), page1.cast(), &mut canary),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(canary, 0x6D);
            assert_eq!(
                CapabilityCheckForSingleSessionSku(null_mut(), page1.cast(), &mut canary),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(canary, 0x6D);

            // Read-only / inaccessible output -> STATUS_ACCESS_VIOLATION.
            assert_eq!(
                CapabilityCheck(null_mut(), cap.as_ptr(), page2),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                CapabilityCheckForSingleSessionSku(null_mut(), cap.as_ptr(), page1),
                STATUS_ACCESS_VIOLATION
            );

            // String terminating right before PAGE_NOACCESS succeeds without over-reading.
            let short = wide_z("ab");
            let short_bytes = short.len() * 2;
            let exact_start = page1.sub(short_bytes);
            std::ptr::copy_nonoverlapping(short.as_ptr().cast::<u8>(), exact_start, short_bytes);
            has = 0;
            assert_eq!(
                CapabilityCheck(null_mut(), exact_start.cast(), &mut has),
                STATUS_SUCCESS
            );
            assert_eq!(has, 1);

            // Non-terminated UTF-16 straddling into PAGE_NOACCESS -> STATUS_ACCESS_VIOLATION.
            let bad_start = page1.sub(4);
            bad_start.cast::<u16>().write_unaligned(b'x' as u16);
            bad_start.add(2).cast::<u16>().write_unaligned(b'y' as u16);
            canary = 0x4Cu8;
            assert_eq!(
                CapabilityCheck(null_mut(), bad_start.cast(), &mut canary),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(canary, 0x4C);

            assert_ne!(VirtualFree(region.cast(), 0, MEM_RELEASE), 0);

            // Direct RtlIsCapabilitySid contract checks.
            assert!(is_capability_sid(&[
                1, 2, 0, 0, 0, 0, 0, 15, 3, 0, 0, 0, 1, 0, 0, 0
            ]));
            assert!(!is_capability_sid(&SID_ALL_APP_PACKAGES));
            assert!(!is_capability_sid(&SID_INTERACTIVE));
            assert!(!is_capability_sid(&[1, 1, 0, 0, 0, 0, 0, 15, 3, 0, 0, 0]));
        }
    }
}
