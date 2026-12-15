//! Per-`HMENU` capability security descriptors for
//! `win32u!NtUserSetUserObjectCapability` / `user32!SetUserObjectCapability` (#2672).
//!
//! # Retail Windows 11 26100 verification
//! - `user32!SetUserObjectCapability` (#2672) tail-jumps directly to
//!   `win32u!NtUserSetUserObjectCapability`, which calls
//!   `win32kbase!UserSetUserObjectCapability(HANDLE hObj, DWORD dwAccessMask, PSID pSid, BOOL bRemove)`.
//! - `UserCaptureSid` requires a 4-byte aligned, readable, valid Win32 SID
//!   (`Revision == 1`, `SubAuthorityCount <= 15`); failure returns `FALSE`
//!   without altering `LastError`.
//! - `NtUserSetUserObjectCapability` validates `hObj` via `HMValidateHandleNoSecure`
//!   (`ERROR_INVALID_HANDLE` on invalid/destroyed handles) and checks ownership
//!   (`ERROR_ACCESS_DENIED` on system/unowned handle types such as `HMONITOR`
//!   and the desktop `HWND`). Among owned USER handle types, only `TYPE_MENU`
//!   (`bType == 2`) has non-zero specific rights in `ObjectGenericMapping[2]`
//!   (`{ 0x00020007, 0x00020FF8, 0x00020000, 0x001F0FFF }`); all other owned
//!   USER types succeed as a no-op without allocating a security descriptor.
//! - On first `bRemove == FALSE` for a live `HMENU`, `HMInitializeSecurityDescriptor`
//!   builds an initial DACL from the **primary** token (`BUILTIN\Administrators`,
//!   `NT AUTHORITY\SYSTEM`, `PrimaryToken.TokenUser`, `S-1-5-90-0-<SessionId>`,
//!   optional `AppContainerSid` with mapped `GENERIC_ALL`, plus optional
//!   `PrimaryToken.LogonSid` with raw `GENERIC_READ | GENERIC_WRITE = 0xC0000000`)
//!   and an initial SACL `SYSTEM_MANDATORY_LABEL_ACE` (`0x7` = `NO_WRITE_UP |
//!   NO_READ_UP | NO_EXECUTE_UP`) at `PrimaryToken.IntegritySid`, with NULL
//!   owner/group.
//! - Adding prepends `(dwAccessMask, pSid)` at index 0 verbatim (no generic
//!   mapping, no deduplication) within Win32 ACL size limits. Removing deletes
//!   the first matching `(AceType=0, AceFlags=0, mask == dwAccessMask, sid == pSid)`
//!   ACE and returns `TRUE`, or `FALSE` if no descriptor or no matching ACE exists.
//! - Every kernel `ValidateHmenu` consumer evaluates `HMSDCheck` unconditionally
//!   against the calling thread's **effective** guest token (no same-process
//!   bypass) and fails with `ERROR_INVALID_MENU_HANDLE` (`1401`) on denial.
//!
//! No menu lock is ever held across token queries or guest callbacks.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{registry, CHECKED, DEFAULT, INVALID_MENU_HANDLE, MIIM_DATA, MIIM_STATE, MIIM_SUBMENU};
use crate::advapi32;
use crate::crash;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};
use crate::user32::{cursor, guest, monitor, set_error, window};

/// `TYPE_MENU` (`bType == 2`) `GENERIC_MAPPING` from `win32kbase!InitSecurity`.
const MENU_GENERIC_READ: u32 = 0x0002_0007;
const MENU_GENERIC_WRITE: u32 = 0x0002_0FF8;
const MENU_GENERIC_EXECUTE: u32 = 0x0002_0000;
const MENU_GENERIC_ALL: u32 = 0x001F_0FFF;
const MENU_GENERIC_MAPPING: [u32; 4] = [
    MENU_GENERIC_READ,
    MENU_GENERIC_WRITE,
    MENU_GENERIC_EXECUTE,
    MENU_GENERIC_ALL,
];

/// Specific `HMENU` access bits enforced by retail `win32kfull!ValidateHmenu` callers.
pub(super) const MENU_ACCESS_QUERY: u32 = 0x0001;
pub(super) const MENU_ACCESS_BAR_INFO: u32 = 0x0005; // 0x0001 | 0x0004
pub(super) const MENU_ACCESS_INSERT: u32 = 0x0010;
pub(super) const MENU_ACCESS_DELETE: u32 = 0x0020;
pub(super) const MENU_ACCESS_MODIFY: u32 = 0x0040;
pub(super) const MENU_ACCESS_ENABLE: u32 = 0x0080;
pub(super) const MENU_ACCESS_CHECK: u32 = 0x0100;
pub(super) const MENU_ACCESS_DEFAULT: u32 = 0x0200;
pub(super) const MENU_ACCESS_DATA: u32 = 0x0400;
pub(super) const MENU_ACCESS_SUBMENU: u32 = 0x0800;

const GENERIC_READ_WRITE: u32 = 0xC000_0000;
const SYSTEM_MANDATORY_LABEL_NO_WRITE_UP: u32 = 0x1;
const SYSTEM_MANDATORY_LABEL_NO_READ_UP: u32 = 0x2;
const SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP: u32 = 0x4;
const MENU_SACL_MASK: u32 = SYSTEM_MANDATORY_LABEL_NO_WRITE_UP
    | SYSTEM_MANDATORY_LABEL_NO_READ_UP
    | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP;
const TOKEN_MANDATORY_POLICY_NO_WRITE_UP: u32 = 0x1;

const CURRENT_PROCESS_TOKEN: HANDLE = (-4isize) as HANDLE;
const CURRENT_EFFECTIVE_TOKEN: HANDLE = (-6isize) as HANDLE;

const TOKEN_INFO_USER: u32 = 1;
const TOKEN_INFO_SESSION_ID: u32 = 12;
const TOKEN_INFO_INTEGRITY_LEVEL: u32 = 25;
const TOKEN_INFO_MANDATORY_POLICY: u32 = 27;
const TOKEN_INFO_LOGON_SID: u32 = 28;
const TOKEN_INFO_APP_CONTAINER_SID: u32 = 31;

const ERROR_INVALID_SID: u32 = 1337;
const ERROR_CANT_OPEN_ANONYMOUS: u32 = 1347;

/// Bounded per-menu DACL storage: both the Win32 `ACL.AclSize` `u16` ceiling
/// (DWORD-aligned `0xFFFC`) and an explicit ACE count ceiling.
const MAX_ACL_BYTES: usize = 0xFFFC;
const MAX_CAPABILITY_ACES: usize = 512;

/// Non-matching synthetic placeholder SID (`S-1-0-4294967294`) placed in the
/// transient self-relative SD header passed to `advapi32::user_object_check`
/// (which requires non-empty owner/group fields), guaranteeing `is_owner == false`
/// so retail NULL-owner semantics (no implicit `OWNER_ACCESS`) are preserved.
const PLACEHOLDER_OWNER_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 0, 0xFE, 0xFF, 0xFF, 0xFF];
/// `S-1-5-7` (`NT AUTHORITY\ANONYMOUS LOGON`).
const SID_ANONYMOUS_LOGON: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0];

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

#[derive(Clone)]
struct AllowAce {
    mask: u32,
    sid: Vec<u8>,
}

/// Security descriptor attached to a live `Menu` after the first capability add.
/// Dropped automatically when `Registry::destroy` removes the `Menu`.
#[derive(Clone)]
pub(super) struct MenuSecurity {
    dacl: Vec<AllowAce>,
    integrity_rid: u32,
    sacl_mask: u32,
}

struct PrimaryIdentity {
    user_sid: Vec<u8>,
    logon_sid: Option<Vec<u8>>,
    app_container_sid: Option<Vec<u8>>,
    session_id: u32,
    integrity_rid: u32,
}

fn map_generic_menu(mut mask: u32) -> u32 {
    if mask & 0x8000_0000 != 0 {
        mask |= MENU_GENERIC_READ;
    }
    if mask & 0x4000_0000 != 0 {
        mask |= MENU_GENERIC_WRITE;
    }
    if mask & 0x2000_0000 != 0 {
        mask |= MENU_GENERIC_EXECUTE;
    }
    if mask & 0x1000_0000 != 0 {
        mask |= MENU_GENERIC_ALL;
    }
    mask & 0x0CFF_FFFF
}

fn parse_integrity_rid(sid: &[u8]) -> Option<u32> {
    if sid.len() == 12 && sid[..8] == [1, 1, 0, 0, 0, 0, 0, 16] {
        Some(u32::from_le_bytes(sid[8..12].try_into().unwrap()))
    } else {
        None
    }
}

fn extract_sid_in_buf(buf: &[u8], ptr_offset: usize) -> Result<Vec<u8>, u32> {
    if buf.len() < ptr_offset + 8 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let ptr = usize::from_le_bytes(buf[ptr_offset..ptr_offset + 8].try_into().unwrap());
    let base = buf.as_ptr() as usize;
    if ptr < base {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let rel = ptr - base;
    if buf.len() < rel + 8 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let rev = buf[rel];
    let sub_count = buf[rel + 1] as usize;
    if rev != 1 || sub_count > 15 {
        return Err(ERROR_INVALID_SID);
    }
    let sid_len = 8 + sub_count * 4;
    if buf.len() < rel + sid_len {
        return Err(ERROR_INVALID_SID);
    }
    Ok(buf[rel..rel + sid_len].to_vec())
}

unsafe fn query_token_info(token: HANDLE, class: u32) -> Result<Vec<u8>, u32> {
    let _guard = LastErrorGuard::capture();
    let mut needed = 0u32;
    if advapi32::GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed) != FALSE {
        return Ok(Vec::new());
    }
    let code = teb::last_error();
    if code != err::ERROR_INSUFFICIENT_BUFFER || needed == 0 || needed as usize > 64 * 1024 {
        return Err(code);
    }
    let mut buf = vec![0u8; needed as usize];
    let mut actual = 0u32;
    if advapi32::GetTokenInformation(token, class, buf.as_mut_ptr(), needed, &mut actual) == FALSE {
        return Err(teb::last_error());
    }
    buf.truncate((actual as usize).min(buf.len()));
    Ok(buf)
}

/// Captures `SubjectContext.PrimaryToken` fields needed by
/// `HMInitializeSecurityDescriptor` without holding the menu lock.
unsafe fn capture_primary_identity() -> Result<PrimaryIdentity, u32> {
    let user_buf = query_token_info(CURRENT_PROCESS_TOKEN, TOKEN_INFO_USER)?;
    let user_sid = extract_sid_in_buf(&user_buf, 0)?;

    let integrity_buf = query_token_info(CURRENT_PROCESS_TOKEN, TOKEN_INFO_INTEGRITY_LEVEL)?;
    let integrity_sid = extract_sid_in_buf(&integrity_buf, 0)?;
    let integrity_rid =
        parse_integrity_rid(&integrity_sid).ok_or(err::ERROR_INVALID_PARAMETER)?;

    let session_id = match query_token_info(CURRENT_PROCESS_TOKEN, TOKEN_INFO_SESSION_ID) {
        Ok(buf) if buf.len() >= 4 => u32::from_le_bytes(buf[0..4].try_into().unwrap()),
        _ => 1,
    };

    let logon_sid = match query_token_info(CURRENT_PROCESS_TOKEN, TOKEN_INFO_LOGON_SID) {
        Ok(buf) if buf.len() >= 24 => {
            let count = u32::from_le_bytes(buf[0..4].try_into().unwrap());
            if count > 0 {
                extract_sid_in_buf(&buf, 8).ok()
            } else {
                None
            }
        }
        _ => None,
    };

    let app_container_sid =
        match query_token_info(CURRENT_PROCESS_TOKEN, TOKEN_INFO_APP_CONTAINER_SID) {
            Ok(buf) if buf.len() >= 8 => {
                let ptr = usize::from_le_bytes(buf[0..8].try_into().unwrap());
                if ptr != 0 {
                    extract_sid_in_buf(&buf, 0).ok()
                } else {
                    None
                }
            }
            _ => None,
        };

    Ok(PrimaryIdentity {
        user_sid,
        logon_sid,
        app_container_sid,
        session_id,
        integrity_rid,
    })
}

/// Retail `win32kbase!UserCaptureSid`: requires 4-byte alignment, safe guest
/// readability, and valid Win32 SID framing (`Revision == 1`, `SubAuthorityCount <= 15`).
unsafe fn capture_sid(sid: *const u8) -> Option<Vec<u8>> {
    let addr = sid as usize;
    if sid.is_null() || addr <= u16::MAX as usize || (addr & 3) != 0 {
        return None;
    }
    if !guest::valid(addr, 8, false) {
        return None;
    }
    let mut head = [0u8; 8];
    if !crash::safe_read(addr as u64, &mut head) {
        return None;
    }
    if head[0] != 1 || head[1] > 15 {
        return None;
    }
    let len = 8 + (head[1] as usize) * 4;
    if !guest::valid(addr, len, false) {
        return None;
    }
    let mut bytes = vec![0u8; len];
    if !crash::safe_read(addr as u64, &mut bytes) || bytes[..8] != head {
        return None;
    }
    Some(bytes)
}

impl MenuSecurity {
    fn from_primary(id: &PrimaryIdentity) -> Self {
        Self::with_generic_all(id, MENU_GENERIC_ALL)
    }

    fn with_generic_all(id: &PrimaryIdentity, all: u32) -> Self {
        let mut dacl = Vec::with_capacity(6);
        // 1. BUILTIN\Administrators (S-1-5-32-544) -> mapped GENERIC_ALL
        dacl.push(AllowAce {
            mask: all,
            sid: advapi32::build_well_known_sid(5, &[32, 544]),
        });
        // 2. NT AUTHORITY\SYSTEM (S-1-5-18) -> mapped GENERIC_ALL
        dacl.push(AllowAce {
            mask: all,
            sid: advapi32::build_well_known_sid(5, &[18]),
        });
        // 3. PrimaryToken.TokenUser -> mapped GENERIC_ALL
        dacl.push(AllowAce {
            mask: all,
            sid: id.user_sid.clone(),
        });
        // 4. Window Manager SID S-1-5-90-0-<SessionId> -> mapped GENERIC_ALL
        dacl.push(AllowAce {
            mask: all,
            sid: advapi32::build_well_known_sid(5, &[0x5A, 0, id.session_id]),
        });
        // 5. PrimaryToken.AppContainerSid (if present) -> mapped GENERIC_ALL
        if let Some(app_sid) = &id.app_container_sid {
            dacl.push(AllowAce {
                mask: all,
                sid: app_sid.clone(),
            });
        }
        // 6. PrimaryToken.LogonSid (if present) -> raw GENERIC_READ | GENERIC_WRITE
        if let Some(logon_sid) = &id.logon_sid {
            dacl.push(AllowAce {
                mask: GENERIC_READ_WRITE,
                sid: logon_sid.clone(),
            });
        }
        Self {
            dacl,
            integrity_rid: id.integrity_rid,
            sacl_mask: MENU_SACL_MASK,
        }
    }

    fn acl_bytes(&self) -> usize {
        8 + self.dacl.iter().map(|ace| 8 + ace.sid.len()).sum::<usize>()
    }

    fn prepend_ace(&mut self, mask: u32, sid: Vec<u8>) -> Result<(), u32> {
        let added = 8 + sid.len();
        if self.dacl.len() >= MAX_CAPABILITY_ACES || self.acl_bytes() + added > MAX_ACL_BYTES {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        // Retail AddCapabilityToDescriptor prepends raw mask at index 0 with no deduplication.
        self.dacl.insert(0, AllowAce { mask, sid });
        Ok(())
    }

    fn remove_ace(&mut self, mask: u32, sid: &[u8]) -> bool {
        let Some(pos) = self
            .dacl
            .iter()
            .position(|ace| ace.mask == mask && ace.sid.as_slice() == sid)
        else {
            return false;
        };
        self.dacl.remove(pos);
        true
    }

    fn encode_dacl_sd(&self) -> Vec<u8> {
        let acl_size = self.acl_bytes();
        let owner_off = 20usize;
        let dacl_off = owner_off + PLACEHOLDER_OWNER_SID.len(); // 32 (DWORD-aligned)
        let mut sd = vec![0u8; dacl_off + acl_size];
        sd[0] = 1; // SECURITY_DESCRIPTOR_REVISION
        sd[2..4].copy_from_slice(&0x8004u16.to_le_bytes()); // SE_SELF_RELATIVE | SE_DACL_PRESENT
        sd[4..8].copy_from_slice(&(owner_off as u32).to_le_bytes());
        sd[8..12].copy_from_slice(&(owner_off as u32).to_le_bytes());
        sd[16..20].copy_from_slice(&(dacl_off as u32).to_le_bytes());
        sd[owner_off..owner_off + PLACEHOLDER_OWNER_SID.len()]
            .copy_from_slice(&PLACEHOLDER_OWNER_SID);

        sd[dacl_off] = 2; // ACL_REVISION
        sd[dacl_off + 2..dacl_off + 4].copy_from_slice(&(acl_size as u16).to_le_bytes());
        sd[dacl_off + 4..dacl_off + 6].copy_from_slice(&(self.dacl.len() as u16).to_le_bytes());

        let mut cursor = dacl_off + 8;
        for ace in &self.dacl {
            let ace_size = (8 + ace.sid.len()) as u16;
            sd[cursor] = 0; // ACCESS_ALLOWED_ACE_TYPE
            sd[cursor + 1] = 0; // AceFlags = 0
            sd[cursor + 2..cursor + 4].copy_from_slice(&ace_size.to_le_bytes());
            sd[cursor + 4..cursor + 8].copy_from_slice(&ace.mask.to_le_bytes());
            sd[cursor + 8..cursor + 8 + ace.sid.len()].copy_from_slice(&ace.sid);
            cursor += ace_size as usize;
        }
        sd
    }

    fn allows_anonymous_subject(&self, desired: u32) -> bool {
        let mut allowed = 0u32;
        for ace in &self.dacl {
            if ace.sid.as_slice() == SID_ANONYMOUS_LOGON {
                allowed |= map_generic_menu(ace.mask);
            }
        }
        (desired & !allowed) == 0
    }

    fn mandatory_integrity_allows(&self, desired: u32) -> bool {
        let token_rid = match unsafe {
            query_token_info(CURRENT_EFFECTIVE_TOKEN, TOKEN_INFO_INTEGRITY_LEVEL)
        } {
            Ok(buf) => match extract_sid_in_buf(&buf, 0).ok().and_then(|s| parse_integrity_rid(&s)) {
                Some(rid) => rid,
                None => return false,
            },
            Err(_) => return false,
        };
        if token_rid >= self.integrity_rid {
            return true;
        }
        let policy = match unsafe {
            query_token_info(CURRENT_EFFECTIVE_TOKEN, TOKEN_INFO_MANDATORY_POLICY)
        } {
            Ok(buf) if buf.len() >= 4 => u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            _ => TOKEN_MANDATORY_POLICY_NO_WRITE_UP,
        };
        let read_bits = MENU_GENERIC_READ & 0x0000_FFFF;
        let write_bits = (MENU_GENERIC_WRITE & 0x0000_FFFF) | 0x010D_0000;
        let exec_bits = MENU_GENERIC_EXECUTE & 0x0000_FFFF;
        let mut blocked = 0u32;
        if self.sacl_mask & SYSTEM_MANDATORY_LABEL_NO_WRITE_UP != 0
            && policy & TOKEN_MANDATORY_POLICY_NO_WRITE_UP != 0
        {
            blocked |= write_bits;
        }
        if self.sacl_mask & SYSTEM_MANDATORY_LABEL_NO_READ_UP != 0 {
            blocked |= read_bits;
        }
        if self.sacl_mask & SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP != 0 {
            blocked |= exec_bits;
        }
        (desired & blocked) == 0
    }

    /// Evaluates DACL (including restricting SIDs and `WRITE_RESTRICTED`) plus
    /// SACL mandatory integrity against the calling thread's effective guest token.
    /// Caller must NOT hold the menu registry lock.
    fn allows_effective_token(&self, desired: u32) -> bool {
        if desired == 0 {
            return true;
        }
        let _guard = LastErrorGuard::capture();
        let sd = self.encode_dacl_sd();
        match advapi32::labeled_user_object_check(&sd, desired, MENU_GENERIC_MAPPING, self.integrity_rid) {
            Ok(_) => self.mandatory_integrity_allows(desired),
            // Kernel HMSDCheck evaluates the anonymous logon token directly
            // (S-1-5-7) rather than failing with user-mode ERROR_CANT_OPEN_ANONYMOUS.
            Err(ERROR_CANT_OPEN_ANONYMOUS) => self.allows_anonymous_subject(desired),
            Err(_) => false,
        }
    }
}

/// Retail `win32kfull!AccessMaskFromMenuItemInfo` (`0x2209e4`) access mask for
/// `SetMenuItemInfo` / `ModifyMenu`.
pub(super) fn menu_item_info_access_mask(mask: u32, state: u32) -> u32 {
    let mut access = MENU_ACCESS_MODIFY;
    if mask & MIIM_STATE != 0 {
        if state & 0x03 != 0 {
            access |= MENU_ACCESS_ENABLE;
        }
        if state & CHECKED != 0 {
            access |= MENU_ACCESS_CHECK;
        }
        if state & DEFAULT != 0 {
            access |= MENU_ACCESS_DEFAULT;
        }
    }
    if mask & MIIM_DATA != 0 {
        access |= MENU_ACCESS_DATA;
    }
    if mask & MIIM_SUBMENU != 0 {
        access |= MENU_ACCESS_SUBMENU;
    }
    access
}

/// Retail `HMValidateHandleWithDescriptor(h, TYPE_MENU, desired)`:
/// fast-paths unprotected menus; for menus with a capability descriptor,
/// evaluates the effective guest token outside the menu lock and sets
/// `ERROR_INVALID_MENU_HANDLE` (`1401`) on denial or invalid handle.
pub(super) fn check_menu_access(h: usize, desired: u32) -> bool {
    let snapshot = {
        let r = registry();
        let Some(menu) = r.menus.get(&h) else {
            drop(r);
            set_error(INVALID_MENU_HANDLE);
            return false;
        };
        if desired == 0 {
            return true;
        }
        match &menu.capability {
            None => return true,
            Some(sec) => sec.clone(),
        }
    };
    if snapshot.allows_effective_token(desired) {
        true
    } else {
        set_error(INVALID_MENU_HANDLE);
        false
    }
}

enum HandleClass {
    OwnedNoOp,
    AccessDenied,
    Invalid,
}

/// Classifies non-`HMENU` USER handles per retail `NtUserSetUserObjectCapability`
/// ownership (`gahti[bType].flags`) and `(ObjectGenericMapping[bType].GenericAll & 0xFFFF) == 0`.
fn classify_non_menu_handle(h: usize) -> HandleClass {
    if h == window::DESKTOP_HWND || monitor::dpi_for_monitor(h).is_some() {
        return HandleClass::AccessDenied;
    }
    if window::exists(h)
        || cursor::icon_dimensions(h).is_some()
        || super::super::is_valid_accel(h)
        || super::super::HOOKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|v| v.handle == h)
        || super::super::WIN_EVENT_HOOKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|v| v.handle == h)
    {
        return HandleClass::OwnedNoOp;
    }
    HandleClass::Invalid
}

/// `BOOL NtUserSetUserObjectCapability(HANDLE hObj, DWORD dwAccessMask, PSID pSid, BOOL bRemove)`
/// (retail `win32u.dll` / `user32.dll` #2672 `SetUserObjectCapability`).
pub unsafe extern "win64" fn NtUserSetUserObjectCapability(
    handle: HANDLE,
    access_mask: u32,
    sid: *const u8,
    remove: BOOL,
) -> BOOL {
    let Some(sid_bytes) = capture_sid(sid) else {
        return FALSE;
    };
    let h = handle as usize;
    if h == 0 {
        set_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }

    let need_primary = remove == FALSE && {
        let r = registry();
        r.menus.get(&h).is_some_and(|m| m.capability.is_none())
    };
    let primary = if need_primary {
        match capture_primary_identity() {
            Ok(id) => Some(id),
            Err(code) => {
                set_error(code);
                return FALSE;
            }
        }
    } else {
        None
    };

    {
        let mut r = registry();
        if let Some(menu) = r.menus.get_mut(&h) {
            if remove != FALSE {
                return BOOL::from(menu.capability.as_mut()
                    .is_some_and(|sec| sec.remove_ace(access_mask, &sid_bytes)));
            }
            if menu.capability.is_none() {
                if let Some(id) = primary {
                    menu.capability = Some(MenuSecurity::from_primary(&id));
                } else {
                    drop(r);
                    let id = match capture_primary_identity() {
                        Ok(id) => id,
                        Err(code) => {
                            set_error(code);
                            return FALSE;
                        }
                    };
                    let mut r2 = registry();
                    let Some(menu2) = r2.menus.get_mut(&h) else {
                        drop(r2);
                        set_error(err::ERROR_INVALID_HANDLE);
                        return FALSE;
                    };
                    let sec = menu2
                        .capability
                        .get_or_insert_with(|| MenuSecurity::from_primary(&id));
                    return match sec.prepend_ace(access_mask, sid_bytes) {
                        Ok(()) => TRUE,
                        Err(code) => {
                            drop(r2);
                            set_error(code);
                            FALSE
                        }
                    };
                }
            }
            let sec = menu.capability.as_mut().unwrap();
            return match sec.prepend_ace(access_mask, sid_bytes) {
                Ok(()) => TRUE,
                Err(code) => {
                    drop(r);
                    set_error(code);
                    FALSE
                }
            };
        }
    }

    match classify_non_menu_handle(h) {
        HandleClass::OwnedNoOp => TRUE,
        HandleClass::AccessDenied => {
            set_error(err::ERROR_ACCESS_DENIED);
            FALSE
        }
        HandleClass::Invalid => {
            set_error(err::ERROR_INVALID_HANDLE);
            FALSE
        }
    }
}

pub use self::NtUserSetUserObjectCapability as SetUserObjectCapability;

// Windows 11 26100: win32kbase!UserSetWindowMessageCapability (1672a0)
// keys descriptors by the full UINT (1ca0e0), and adds or removes one
// ACCESS_ALLOWED_ACE per call. WinMsgCapGenericMapping at 2783b0.
// As in misc/filter.rs, same-process sends do not require a UIPI grant.
#[derive(Default)]
pub(in crate::user32) struct MessageCapabilities(std::collections::HashMap<u32, MenuSecurity>);

const MESSAGE_ACCESS: u32 = 0x10001;
const MESSAGE_GENERIC_ALL: u32 = 0x1f0001;
const MAX_MESSAGE_DESCRIPTORS: usize = 128;

/// user32 #2673 (74620) forwards directly to win32kfull 25cf50.
pub unsafe extern "win64" fn NtUserSetWindowMessageCapability(
    hwnd: crate::types::HWND,
    message: u32,
    sid: *const u8,
    remove: BOOL,
) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let Some(owner) = window::get(h) else {
        set_error(crate::user32::e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let Some(sid) = capture_sid(sid) else { return FALSE };
    // Query the primary token outside the window and handle-table locks.
    let initial = if remove == FALSE && !owner.data().message_capabilities.0.contains_key(&message) {
        match capture_primary_identity() {
            Ok(id) => Some(MenuSecurity::with_generic_all(&id, MESSAGE_GENERIC_ALL)),
            Err(code) => {
                set_error(code);
                return FALSE;
            }
        }
    } else {
        None
    };
    let result = window::with_live_window(h, |live| {
        let mut d = live.data();
        if !std::ptr::eq(live, owner.as_ref()) || d.destroying {
            return Err(crate::user32::e::INVALID_WINDOW_HANDLE);
        }
        let entries = &mut d.message_capabilities.0;
        if remove != FALSE {
            return Ok(entries.get_mut(&message).is_some_and(|sd| sd.remove_ace(MESSAGE_ACCESS, &sid)));
        }
        if let Some(sd) = entries.get_mut(&message) {
            sd.prepend_ace(MESSAGE_ACCESS, sid)?;
        } else {
            if entries.len() >= MAX_MESSAGE_DESCRIPTORS {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            let mut sd = initial.ok_or(err::ERROR_INVALID_HANDLE)?;
            sd.prepend_ace(MESSAGE_ACCESS, sid)?;
            entries.insert(message, sd);
        }
        Ok(true)
    });
    match result.unwrap_or(Err(crate::user32::e::INVALID_WINDOW_HANDLE)) {
        Ok(changed) => BOOL::from(changed),
        Err(code) => {
            set_error(code);
            FALSE
        }
    }
}

pub use self::NtUserSetWindowMessageCapability as SetWindowMessageCapability;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        build_well_known_sid, CreateRestrictedToken, DuplicateTokenEx, ImpersonateAnonymousToken,
        ImpersonateSelf, OpenProcessToken, RevertToSelf, SetThreadToken, SetTokenInformation,
    };
    use crate::handles::{self, CURRENT_PROCESS, CURRENT_THREAD};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads::CreateEventW;
    use crate::user32::misc::menu::{
        bar::{GetMenuBarInfo, GetMenuItemRect, HiliteMenuItem, MenuItemFromPoint, SetSystemMenu},
        set_menu_flag_rtl,
        tracking::TrackPopupMenuEx,
        AppendMenuA, CheckMenuItem, CreateMenu, CreatePopupMenu, DeleteMenu, DestroyMenu,
        EnableMenuItem, GetMenuContextHelpId, GetMenuIndex, GetMenuItemCount, InsertMenuA,
        IsMenu, RemoveMenu, SetMenu, SetMenuContextHelpId, SetMenuDefaultItem, SetMenuInfo,
        SetMenuItemInfoW, BY_POSITION, POPUP,
    };
    use crate::user32::{RECT, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};

    const TOKEN_ALL_ACCESS: u32 = 0x000F_01FF;
    const TOKEN_IMPERSONATION: u32 = 2;
    const SECURITY_IMPERSONATION: u32 = 2;
    const WRITE_RESTRICTED: u32 = 0x8;
    const SE_GROUP_INTEGRITY: u32 = 0x20;
    const PAGE_STRIDE: usize = 0x4000;

    struct RevertGuard;
    impl Drop for RevertGuard {
        fn drop(&mut self) {
            unsafe {
                RevertToSelf();
            }
        }
    }

    struct TokenHandle(HANDLE);
    impl Drop for TokenHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                handles::close(self.0);
            }
        }
    }

    #[repr(C, align(4))]
    struct AlignedSid([u8; 68], usize);

    impl AlignedSid {
        fn from_bytes(bytes: &[u8]) -> Self {
            assert!(bytes.len() <= 68);
            let mut buf = [0u8; 68];
            buf[..bytes.len()].copy_from_slice(bytes);
            Self(buf, bytes.len())
        }
        fn as_ptr(&self) -> *const u8 {
            self.0.as_ptr()
        }
        fn as_slice(&self) -> &[u8] {
            &self.0[..self.1]
        }
    }

    fn sid_list_bytes(sid: &AlignedSid) -> [u8; 16] {
        let mut row = [0u8; 16];
        row[0..8].copy_from_slice(&(sid.as_ptr() as usize).to_le_bytes());
        row
    }

    #[test]
    fn message_grants_use_the_window_generation_and_consume_one_ace() {
        let _lock = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let sid = AlignedSid::from_bytes(&build_well_known_sid(15, &[3, 7]));
        unsafe {
            let h = window::create_virtual_dialog_hwnd("MessageCaps", "", 0, WNDPROC_HANDLE_DEF_WINDOW_W);
            let hwnd = h as crate::types::HWND;
            for _ in 0..2 {
                assert_eq!(SetWindowMessageCapability(hwnd, 0x12345, sid.as_ptr(), FALSE), TRUE);
            }
            let owner = window::get(h).unwrap();
            {
                let d = owner.data();
                let sd = &d.message_capabilities.0[&0x12345];
                assert_eq!(sd.dacl[0].mask, MESSAGE_ACCESS);
                assert_eq!(sd.dacl[1].sid, sid.as_slice());
                assert_eq!(sd.dacl[2].mask, MESSAGE_GENERIC_ALL);
            }
            assert_eq!(NtUserSetWindowMessageCapability(hwnd, 0x2345, sid.as_ptr(), TRUE), FALSE);
            for expected in [TRUE, TRUE, FALSE] {
                assert_eq!(NtUserSetWindowMessageCapability(hwnd, 0x12345, sid.as_ptr(), TRUE), expected);
            }
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(SetWindowMessageCapability(hwnd, 0x12345, sid.as_ptr(), FALSE), FALSE);
            assert_eq!(teb::last_error(), crate::user32::e::INVALID_WINDOW_HANDLE);
        }
    }

    unsafe fn make_restricted_impersonation(
        flags: u32,
        restrict_sid: &AlignedSid,
    ) -> TokenHandle {
        let mut primary: HANDLE = null_mut();
        assert_eq!(
            OpenProcessToken(CURRENT_PROCESS, TOKEN_ALL_ACCESS, &mut primary),
            TRUE
        );
        let primary = TokenHandle(primary);
        let row = sid_list_bytes(restrict_sid);
        let mut restricted: HANDLE = null_mut();
        assert_eq!(
            CreateRestrictedToken(
                primary.0,
                flags,
                0,
                null(),
                0,
                null(),
                1,
                row.as_ptr(),
                &mut restricted,
            ),
            TRUE
        );
        let restricted = TokenHandle(restricted);
        let mut imp: HANDLE = null_mut();
        assert_eq!(
            DuplicateTokenEx(
                restricted.0,
                TOKEN_ALL_ACCESS,
                null_mut(),
                SECURITY_IMPERSONATION,
                TOKEN_IMPERSONATION,
                &mut imp,
            ),
            TRUE
        );
        TokenHandle(imp)
    }

    #[test]
    fn restricted_token_enforces_exact_menu_access_masks_and_removal() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _revert = RevertGuard;
        unsafe {
            let cap_sid = AlignedSid::from_bytes(&build_well_known_sid(5, &[21, 384, 1, 2, 3]));
            let menu = CreateMenu();
            let sub = CreatePopupMenu();
            assert_ne!(menu, 0);
            assert_ne!(sub, 0);
            assert_eq!(AppendMenuA(menu, 0, 10, c"One".as_ptr().cast()), TRUE);
            assert_eq!(AppendMenuA(menu, POPUP, sub, c"Sub".as_ptr().cast()), TRUE);
            assert_eq!(AppendMenuA(sub, 0, 20, c"Two".as_ptr().cast()), TRUE);

            // Remove before initial add returns FALSE and does not install an SD.
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), TRUE),
                FALSE
            );

            // Grant only 0x0080 (EnableMenuItem) to cap_sid.
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                TRUE
            );

            let imp = make_restricted_impersonation(0, &cap_sid);
            assert_eq!(SetThreadToken(null(), imp.0), TRUE);

            // Positive: EnableMenuItem (0x0080) succeeds.
            assert_eq!(EnableMenuItem(menu, 10, 1), 0);

            // Negative: all other specific rights fail with ERROR_INVALID_MENU_HANDLE (1401).
            assert_eq!(CheckMenuItem(menu, 10, CHECKED), u32::MAX);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            assert_eq!(DeleteMenu(menu, 10, 0), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(RemoveMenu(menu, 10, 0), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(DestroyMenu(menu), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(IsMenu(menu), TRUE);
            assert_eq!(GetMenuItemCount(menu), 2);

            assert_eq!(InsertMenuA(menu, 0, BY_POSITION, 11, c"New".as_ptr().cast()), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            assert_eq!(SetMenuDefaultItem(menu, 0, 1), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            assert_eq!(SetMenuContextHelpId(menu, 55), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(GetMenuContextHelpId(menu), 0);

            assert_eq!(set_menu_flag_rtl(menu), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            assert_eq!(GetMenuIndex(menu, sub), u32::MAX);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            let mut mi = [0u8; 40];
            mi[0..4].copy_from_slice(&40u32.to_le_bytes());
            mi[4..8].copy_from_slice(&4u32.to_le_bytes()); // MIM_HELPID -> 0x0040
            mi[24..28].copy_from_slice(&77u32.to_le_bytes());
            assert_eq!(SetMenuInfo(menu, mi.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            mi[4..8].copy_from_slice(&8u32.to_le_bytes()); // MIM_MENUDATA -> 0x0400
            mi[32..40].copy_from_slice(&0x1234usize.to_le_bytes());
            assert_eq!(SetMenuInfo(menu, mi.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            // Grant 0x0400 (MENU_ACCESS_DATA): MIM_MENUDATA succeeds while non-data still fails.
            assert_eq!(
                SetUserObjectCapability(menu as HANDLE, MENU_ACCESS_DATA, cap_sid.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(SetMenuInfo(menu, mi.as_ptr()), TRUE);
            mi[4..8].copy_from_slice(&4u32.to_le_bytes());
            assert_eq!(SetMenuInfo(menu, mi.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            // Grant 0x0040 (MENU_ACCESS_MODIFY): SetMenuContextHelpId and plain SetMenuItemInfoW
            // succeed, while SetMenuItemInfoW setting MFS_CHECKED (0x0040 | 0x0100) still fails.
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_MODIFY, cap_sid.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(SetMenuContextHelpId(menu, 88), TRUE);
            assert_eq!(GetMenuContextHelpId(menu), 88);

            let mut mii = [0u8; 80];
            mii[0..4].copy_from_slice(&80u32.to_le_bytes());
            mii[4..8].copy_from_slice(&2u32.to_le_bytes()); // MIIM_ID -> 0x0040 only
            mii[16..20].copy_from_slice(&12u32.to_le_bytes());
            assert_eq!(SetMenuItemInfoW(menu, 0, TRUE, mii.as_ptr()), TRUE);

            mii[4..8].copy_from_slice(&MIIM_STATE.to_le_bytes());
            mii[12..16].copy_from_slice(&CHECKED.to_le_bytes()); // 0x0040 | 0x0100
            assert_eq!(SetMenuItemInfoW(menu, 0, TRUE, mii.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            // Duplicate add (no dedup): must remove twice to revoke 0x0080.
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(EnableMenuItem(menu, 12, 0), 1);
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), TRUE),
                FALSE
            );
            assert_eq!(EnableMenuItem(menu, 12, 1), -1);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            // Raw GENERIC_READ (0x8000_0000) maps to 0x0002_0007 at check time,
            // but removal matches the raw mask verbatim.
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, 0x8000_0000, cap_sid.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(GetMenuIndex(menu, sub), 1);
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_GENERIC_READ, cap_sid.as_ptr(), TRUE),
                FALSE
            );
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, 0x8000_0000, cap_sid.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(GetMenuIndex(menu, sub), u32::MAX);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            assert_eq!(RevertToSelf(), TRUE);
            assert_eq!(DestroyMenu(menu), TRUE);
            assert_eq!(IsMenu(sub), FALSE);
        }
    }

    #[test]
    fn anonymous_write_restricted_and_low_integrity_tokens_are_enforced() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _revert = RevertGuard;
        unsafe {
            let anon_sid = AlignedSid::from_bytes(&SID_ANONYMOUS_LOGON);
            let cap_sid = AlignedSid::from_bytes(&build_well_known_sid(5, &[21, 384, 9, 8, 7]));
            let hwnd = window::create_virtual_dialog_hwnd(
                "Cap384Bar",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as crate::types::HWND;
            let menu = CreateMenu();
            assert_eq!(AppendMenuA(menu, 0, 101, c"File".as_ptr().cast()), TRUE);
            assert_eq!(SetMenu(hwnd, menu), TRUE);

            // 1. Anonymous logon token: S-1-5-7 granted only 0x0080.
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, anon_sid.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(ImpersonateAnonymousToken(CURRENT_THREAD), TRUE);
            assert_eq!(EnableMenuItem(menu, 101, 1), 0);
            assert_eq!(CheckMenuItem(menu, 101, CHECKED), u32::MAX);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(DeleteMenu(menu, 101, 0), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(HiliteMenuItem(hwnd, menu, 101, 0x80), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            let mut rc = RECT::default();
            assert_eq!(GetMenuItemRect(hwnd, menu, 0, &mut rc), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(MenuItemFromPoint(hwnd, menu, 0), -1);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            let mut mbi = [0u8; 48];
            mbi[0..4].copy_from_slice(&48u32.to_le_bytes());
            assert_eq!(GetMenuBarInfo(hwnd, -3, 0, mbi.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(TrackPopupMenuEx(menu, 0, 0, 0, hwnd, null()), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(SetSystemMenu(hwnd, menu), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);

            assert_eq!(RevertToSelf(), TRUE);
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, anon_sid.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(ImpersonateAnonymousToken(CURRENT_THREAD), TRUE);
            assert_eq!(EnableMenuItem(menu, 101, 0), -1);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(RevertToSelf(), TRUE);

            // 2. WRITE_RESTRICTED token: reads (0x0001 / 0x0005) pass without cap_sid,
            // writes (0x0080) fail until cap_sid is granted 0x0080.
            let wr_imp = make_restricted_impersonation(WRITE_RESTRICTED, &cap_sid);
            assert_eq!(SetThreadToken(null(), wr_imp.0), TRUE);
            assert_eq!(GetMenuItemRect(hwnd, menu, 0, &mut rc), TRUE);
            assert_eq!(GetMenuBarInfo(hwnd, -3, 0, mbi.as_mut_ptr()), TRUE);
            assert_eq!(EnableMenuItem(menu, 101, 0), -1);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(EnableMenuItem(menu, 101, 0), 1);
            assert_eq!(RevertToSelf(), TRUE);

            // 3. Lowered integrity token (Low 0x1000 < Medium 0x2000): denied by SACL 0x7.
            let mut primary: HANDLE = null_mut();
            assert_eq!(
                OpenProcessToken(CURRENT_PROCESS, TOKEN_ALL_ACCESS, &mut primary),
                TRUE
            );
            let primary = TokenHandle(primary);
            let mut low_imp: HANDLE = null_mut();
            assert_eq!(
                DuplicateTokenEx(
                    primary.0,
                    TOKEN_ALL_ACCESS,
                    null_mut(),
                    SECURITY_IMPERSONATION,
                    TOKEN_IMPERSONATION,
                    &mut low_imp,
                ),
                TRUE
            );
            let low_imp = TokenHandle(low_imp);
            let low_sid = AlignedSid::from_bytes(&build_well_known_sid(16, &[0x1000]));
            let mut tml = [0u8; 16];
            tml[0..8].copy_from_slice(&(low_sid.as_ptr() as usize).to_le_bytes());
            tml[8..12].copy_from_slice(&SE_GROUP_INTEGRITY.to_le_bytes());
            assert_eq!(
                SetTokenInformation(low_imp.0, TOKEN_INFO_INTEGRITY_LEVEL, tml.as_ptr(), 16),
                TRUE
            );
            assert_eq!(SetThreadToken(null(), low_imp.0), TRUE);
            assert_eq!(GetMenuItemRect(hwnd, menu, 0, &mut rc), FALSE);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(EnableMenuItem(menu, 101, 1), -1);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(RevertToSelf(), TRUE);

            // 4. SecurityAnonymous impersonation level fails access checks.
            assert_eq!(ImpersonateSelf(0), TRUE);
            assert_eq!(EnableMenuItem(menu, 101, 1), -1);
            assert_eq!(teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(RevertToSelf(), TRUE);

            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(IsMenu(menu), FALSE);
        }
    }

    #[test]
    fn validation_handle_classification_teardown_and_bounds() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let cap_sid = AlignedSid::from_bytes(&build_well_known_sid(5, &[21, 384, 5, 6, 7]));
            let menu = CreateMenu();
            let child = CreatePopupMenu();
            assert_eq!(AppendMenuA(menu, POPUP, child, c"Child".as_ptr().cast()), TRUE);

            // SID validation errors return FALSE without modifying LastError.
            const SENTINEL: u32 = 0x55AA;
            teb::set_last_error(SENTINEL);
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, null(), FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), SENTINEL);

            // Unaligned SID pointers (+1, +2, +3 from a 4-byte aligned base).
            let mut unaligned = [0u32; 10];
            let base = unaligned.as_mut_ptr().cast::<u8>();
            for off in 1..=3 {
                let dst = base.add(off);
                std::ptr::copy_nonoverlapping(cap_sid.as_ptr(), dst, cap_sid.as_slice().len());
                teb::set_last_error(SENTINEL);
                assert_eq!(
                    NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, dst, FALSE),
                    FALSE
                );
                assert_eq!(teb::last_error(), SENTINEL);
            }

            // Invalid revision and sub-authority count > 15.
            let bad_rev = AlignedSid::from_bytes(&[2, 1, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0]);
            let bad_cnt = AlignedSid::from_bytes(&[1, 16, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0]);
            for bad in [&bad_rev, &bad_cnt] {
                teb::set_last_error(SENTINEL);
                assert_eq!(
                    NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, bad.as_ptr(), FALSE),
                    FALSE
                );
                assert_eq!(teb::last_error(), SENTINEL);
            }

            // Guard-page probe: PAGE_NOACCESS and straddle fail preserving LastError;
            // flush valid SID before guard page succeeds.
            let region = VirtualAlloc(null_mut(), PAGE_STRIDE * 2, 0x3000, 0x04).cast::<u8>();
            assert!(!region.is_null());
            let guard = region.add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(guard.cast(), PAGE_STRIDE, 0x01, &mut old_prot), TRUE);

            teb::set_last_error(SENTINEL);
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, guard, FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), SENTINEL);

            let straddle = guard.sub(8);
            std::ptr::copy_nonoverlapping(cap_sid.as_ptr(), straddle, 8);
            teb::set_last_error(SENTINEL);
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, straddle, FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), SENTINEL);

            let flush = guard.sub(cap_sid.as_slice().len());
            std::ptr::copy_nonoverlapping(cap_sid.as_ptr(), flush, cap_sid.as_slice().len());
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, flush, FALSE),
                TRUE
            );
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, flush, TRUE),
                TRUE
            );
            assert_eq!(VirtualFree(region.cast(), 0, 0x8000), TRUE);

            // Handle classification: invalid, kernel object, desktop, owned HWND.
            assert_eq!(
                NtUserSetUserObjectCapability(null_mut(), MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            let ev = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!ev.is_null());
            assert_eq!(
                NtUserSetUserObjectCapability(ev, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert!(handles::close(ev));

            assert_eq!(
                NtUserSetUserObjectCapability(
                    window::GetDesktopWindow(),
                    MENU_ACCESS_ENABLE,
                    cap_sid.as_ptr(),
                    FALSE,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            let hmon = monitor::MonitorFromWindow(null_mut(), 1);
            assert_ne!(hmon, 0);
            assert_eq!(
                NtUserSetUserObjectCapability(hmon as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            let hwnd = window::create_virtual_dialog_hwnd(
                "Cap384Owned",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as crate::types::HWND;
            assert_eq!(
                NtUserSetUserObjectCapability(hwnd, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(window::DestroyWindow(hwnd), TRUE);

            // Bounded storage: filling up to MAX_CAPABILITY_ACES succeeds, next fails with
            // ERROR_NOT_ENOUGH_MEMORY, and removing one frees a slot.
            let initial_len = registry().menus[&menu].capability.as_ref().unwrap().dacl.len();
            let remaining = MAX_CAPABILITY_ACES - initial_len;
            for _ in 0..remaining {
                assert_eq!(
                    NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                    TRUE
                );
            }
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(
                NtUserSetUserObjectCapability(menu as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                TRUE
            );

            // Teardown: destroying parent drops both parent and submenu capability state.
            assert_eq!(
                NtUserSetUserObjectCapability(child as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(DestroyMenu(menu), TRUE);
            for dead in [menu, child] {
                assert_eq!(
                    NtUserSetUserObjectCapability(dead as HANDLE, MENU_ACCESS_ENABLE, cap_sid.as_ptr(), FALSE),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            }
        }
    }
}
