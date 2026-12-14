//! Local Win64 token state. Copies used for new token IDs own independent
//! defaults and restrictions. Handles to the same token share adjustments.
//! Reference layouts and errors from Wine 12.0-rc2 server/token.c,
//! dlls/kernelbase/security.c and include/winnt.h. Copyright 1998 Alexandre
//! Julliard, 2003 Mike McCormack, 2005 Robert Shearman, 1999-2000 Juergen
//! Schmied, 2003 CodeWeavers Inc., Ulrich Czekalla, 2006 Robert Reif.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    access::read_sid, guest_io as io, token_default_groups, token_default_privileges,
    token_primary_group_sid, token_user_sid, trustee, TokenObj, ERROR_NOT_ALL_ASSIGNED, NEXT_LUID,
    SECURITY_IMPERSONATION, SE_GROUP_ENABLED, SE_GROUP_ENABLED_BY_DEFAULT, SE_GROUP_INTEGRITY,
    SE_GROUP_MANDATORY, SE_PRIVILEGE_ENABLED, TOKEN_DEFAULT_DACL, TOKEN_IMPERSONATION,
};
use crate::handles;
use crate::types::{err::*, BOOL, FALSE, HANDLE, TRUE};
use std::sync::{atomic::Ordering, Arc, Mutex};

const ERROR_INVALID_ACL: u32 = 1336;
const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 16;
const SE_PRIVILEGE_REMOVED: u32 = 4;
const ERROR_CANT_DISABLE_MANDATORY: u32 = 1310;
const ERROR_CANT_ENABLE_DENY_ONLY: u32 = 629;
const ERROR_BAD_TOKEN_TYPE: u32 = 1349;
const TOKEN_DUPLICATE: u32 = 2;
const TOKEN_IMPERSONATE: u32 = 4;
const TOKEN_QUERY: u32 = 8;
const TOKEN_ADJUST_PRIVILEGES: u32 = 0x20;
const TOKEN_ADJUST_GROUPS: u32 = 0x40;
const TOKEN_ADJUST_DEFAULT: u32 = 0x80;
const TOKEN_ADJUST_SESSIONID: u32 = 0x100;

#[derive(Clone)]
pub(super) struct State {
    pub(super) modified_id: u64,
    pub(super) user_attrs: u32,
    pub(super) groups: Vec<(Vec<u8>, u32)>,
    pub(super) privileges: Vec<(u64, u32)>,
    pub(super) restricted: Vec<(Vec<u8>, u32)>,
    pub(super) filtered: bool,
    pub(super) write_restricted: bool,
    pub(super) mandatory_policy: u32,
    pub(super) software_level: Option<u32>,
    pub(super) owner: Vec<u8>,
    pub(super) primary_group: Vec<u8>,
    pub(super) dacl: Vec<u8>,
}

impl State {
    pub(super) fn process() -> Self {
        Self {
            modified_id: NEXT_LUID.fetch_add(1, Ordering::Relaxed),
            user_attrs: 0,
            groups: token_default_groups(),
            privileges: token_default_privileges(),
            restricted: Vec::new(),
            filtered: false,
            write_restricted: false,
            mandatory_policy: super::TOKEN_MANDATORY_POLICY_NO_WRITE_UP,
            software_level: None,
            owner: token_user_sid(),
            primary_group: token_primary_group_sid(),
            dacl: TOKEN_DEFAULT_DACL.to_vec(),
        }
    }

    pub(super) fn integrity(&self) -> &[u8] {
        self.groups
            .iter()
            .find(|(_, flags)| *flags & SE_GROUP_INTEGRITY != 0)
            .map_or(&[], |(sid, _)| sid.as_slice())
    }

    // LUA filtering only removes rights. No SID removed by a previous
    // restriction can be re-enabled by applying this filter again.
    pub(super) fn limit_to_user(&mut self) {
        let admin = super::build_sid(5, &[32, 544]);
        let power = super::build_sid(5, &[32, 547]);
        for (sid, flags) in &mut self.groups {
            if sid == &admin || sid == &power {
                *flags &= !(SE_GROUP_ENABLED | SE_GROUP_ENABLED_BY_DEFAULT | 8);
                *flags |= SE_GROUP_USE_FOR_DENY_ONLY;
            }
        }
        self.privileges.retain(|(id, _)| *id == 23);
    }

    fn touch(&mut self) {
        self.modified_id = NEXT_LUID.fetch_add(1, Ordering::Relaxed);
    }
}

/// Pin the original token while a guest helper temporarily enables privileges.
/// Reopening the current thread token on release would modify the wrong user
/// after an intervening SetThreadToken or RevertToSelf.
pub(crate) struct TemporaryPrivileges {
    state: Arc<Mutex<State>>,
    enabled: Vec<u64>,
}

impl TemporaryPrivileges {
    pub(crate) fn enable(token: HANDLE, requests: &[u32]) -> Result<Self, u32> {
        let token = TokenObj::resolve(token, TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES)?;
        let mut state = token.state.lock().unwrap();
        if requests.iter().any(|&id| !state.privileges.iter().any(|p| p.0 == u64::from(id))) {
            return Err(ERROR_NOT_ALL_ASSIGNED);
        }
        let mut enabled = Vec::new();
        for (id, flags) in &mut state.privileges {
            if *flags & SE_PRIVILEGE_ENABLED == 0
                && requests.iter().any(|&request| u64::from(request) == *id)
            {
                enabled.push(*id);
                *flags |= SE_PRIVILEGE_ENABLED;
            }
        }
        if !enabled.is_empty() {
            state.touch();
        }
        drop(state);
        Ok(Self { state: token.state, enabled })
    }

    pub(crate) fn revert_if_current(&self) {
        if super::current_thread_impersonation_token()
            .is_some_and(|t| Arc::ptr_eq(&t.state, &self.state))
        {
            super::set_current_thread_impersonation_token(None);
        }
    }
}

impl Drop for TemporaryPrivileges {
    fn drop(&mut self) {
        if self.enabled.is_empty() {
            return;
        }
        let mut state = self.state.lock().unwrap();
        let mut changed = false;
        for (id, flags) in &mut state.privileges {
            if self.enabled.contains(id) && *flags & SE_PRIVILEGE_ENABLED != 0 {
                *flags &= !SE_PRIVILEGE_ENABLED;
                changed = true;
            }
        }
        if changed {
            state.touch();
        }
    }
}

impl TokenObj {
    pub(super) fn snapshot(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    pub(super) fn duplicate(
        &self,
        token_type: u32,
        level: u32,
        access: u32,
        mut state: State,
    ) -> Arc<TokenObj> {
        state.touch();
        Arc::new(TokenObj {
            token_type,
            imp_level: level,
            access,
            token_id: NEXT_LUID.fetch_add(1, Ordering::Relaxed),
            auth_id: self.auth_id,
            state: Arc::new(Mutex::new(state)),
            anonymous: self.anonymous,
        })
    }
}

unsafe fn set_thread(thread: *const HANDLE, token: HANDLE) -> Result<(), u32> {
    if !thread.is_null() {
        let target = usize::from_le_bytes(io::read(thread.cast())?) as HANDLE;
        let id = crate::kernel32::threads::GetThreadId(target);
        if id == 0 {
            return Err(ERROR_INVALID_HANDLE);
        }
        if id != crate::kernel32::threads::GetCurrentThreadId() {
            return Err(ERROR_ACCESS_DENIED);
        }
    }
    let impersonation = if token.is_null() {
        None
    } else {
        let original = TokenObj::resolve(token, TOKEN_IMPERSONATE)?;
        if original.token_type != TOKEN_IMPERSONATION {
            return Err(ERROR_BAD_TOKEN_TYPE);
        }
        Some(Arc::new(original))
    };
    super::set_current_thread_impersonation_token(impersonation);
    Ok(())
}

pub unsafe extern "win64" fn SetThreadToken(thread: *const HANDLE, token: HANDLE) -> BOOL {
    io::boolean(set_thread(thread, token))
}

pub unsafe extern "win64" fn ImpersonateSelf(level: u32) -> BOOL {
    if level > 3 {
        return super::err(1346, FALSE);
    }
    let source = super::new_process_token_handle(0x000f_01ff);
    let active = source.duplicate(TOKEN_IMPERSONATION, level, source.access, source.snapshot());
    super::set_current_thread_impersonation_token(Some(active));
    TRUE
}

pub unsafe extern "win64" fn ImpersonateAnonymousToken(thread: HANDLE) -> BOOL {
    let id = crate::kernel32::threads::GetThreadId(thread);
    if id == 0 {
        return super::err(ERROR_INVALID_HANDLE, FALSE);
    }
    if id != crate::kernel32::threads::GetCurrentThreadId() {
        return super::err(ERROR_ACCESS_DENIED, FALSE);
    }
    // The anonymous logon token may not be opened for queries. Keep this
    // separate from an ordinary token at SecurityAnonymous impersonation level.
    let mut state = State::process();
    state.owner = super::build_sid(5, &[7]);
    state.primary_group = state.owner.clone();
    state.privileges.clear();
    state.groups.clear();
    let token = TokenObj {
        token_type: TOKEN_IMPERSONATION,
        imp_level: SECURITY_IMPERSONATION,
        access: 0,
        token_id: NEXT_LUID.fetch_add(1, Ordering::Relaxed),
        auth_id: 0x3e6,
        state: Arc::new(Mutex::new(state)),
        anonymous: true,
    };
    super::set_current_thread_impersonation_token(Some(Arc::new(token)));
    TRUE
}

unsafe fn read_list<const STRIDE: usize, T>(
    addr: *const u8,
    count: u32,
    mut decode: impl FnMut([u8; STRIDE]) -> Result<T, u32>,
) -> Result<Vec<T>, u32> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > 4096 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    io::check(addr as usize, count as usize * STRIDE, false)?;
    let mut list = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        list.push(decode(io::read(addr.wrapping_add(i * STRIDE))?)?);
    }
    Ok(list)
}

unsafe fn sid_list(addr: *const u8, count: u32) -> Result<Vec<(Vec<u8>, u32)>, u32> {
    read_list::<16, _>(addr, count, |row| {
        let sid = usize::from_le_bytes(row[..8].try_into().unwrap()) as *const u8;
        let attrs = u32::from_le_bytes(row[8..12].try_into().unwrap());
        Ok((read_sid(sid)?, attrs))
    })
}

unsafe fn luid_list(addr: *const u8, count: u32) -> Result<Vec<(u64, u32)>, u32> {
    read_list::<12, _>(addr, count, |row| {
        let luid = u64::from_le_bytes(row[..8].try_into().unwrap());
        let attrs = u32::from_le_bytes(row[8..].try_into().unwrap());
        Ok((luid, attrs))
    })
}

fn previous_slots(previous: *mut u8, cap: u32, returned: *mut u32, need: usize) -> Result<(), u32> {
    if previous.is_null() {
        return Ok(());
    }
    if returned.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let size = need.min(cap as usize);
    if !trustee::valid_outputs(&[(previous as usize, size), (returned as usize, 4)]) {
        return Err(ERROR_NOACCESS);
    }
    unsafe {
        returned.write_unaligned(need as u32);
    }
    if size < need {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    Ok(())
}

fn adjusted(result: Result<bool, u32>) -> BOOL {
    match result {
        Ok(complete) => super::err(
            if complete {
                ERROR_SUCCESS
            } else {
                ERROR_NOT_ALL_ASSIGNED
            },
            TRUE,
        ),
        Err(e) => super::err(e, FALSE),
    }
}

// TOKEN_PRIVILEGES has a four-byte header and tightly packed 12-byte entries.
// Removed privileges are deliberately absent from PreviousState. Changes are
// committed only after the full previous-state buffer has been validated.
pub unsafe extern "win64" fn AdjustTokenPrivileges(
    token: HANDLE,
    disable_all: BOOL,
    new: *const u32,
    cap: u32,
    previous: *mut u32,
    returned: *mut u32,
) -> BOOL {
    adjusted((|| {
        let needed = TOKEN_ADJUST_PRIVILEGES | if previous.is_null() { 0 } else { TOKEN_QUERY };
        let object = TokenObj::resolve(token, needed)?;
        let requests = if disable_all == 0 {
            let count = u32::from_le_bytes(io::read(new.cast())?);
            luid_list(new.cast::<u8>().wrapping_add(4), count)?
        } else {
            Vec::new()
        };
        let mut state = object.state.lock().unwrap();
        let complete = requests
            .iter()
            .all(|(id, _)| state.privileges.iter().any(|(held, _)| held == id));
        let mut next = state.privileges.clone();
        let mut prior = Vec::new();
        next.retain_mut(|(id, attrs)| {
            let request = if disable_all != 0 {
                0
            } else if let Some((_, v)) = requests.iter().find(|(wanted, _)| wanted == id) {
                *v
            } else {
                return true;
            };
            if request & SE_PRIVILEGE_REMOVED != 0 {
                return false;
            }
            let changed = (*attrs & !SE_PRIVILEGE_ENABLED) | (request & SE_PRIVILEGE_ENABLED);
            if changed != *attrs {
                prior.push((*id, *attrs));
                *attrs = changed;
            }
            true
        });
        previous_slots(previous.cast(), cap, returned, 4 + prior.len() * 12)?;
        if !previous.is_null() {
            previous.write_unaligned(prior.len() as u32);
            for (i, (id, attrs)) in prior.into_iter().enumerate() {
                let p = previous.cast::<u8>().add(4 + 12 * i);
                p.cast::<u64>().write_unaligned(id);
                p.add(8).cast::<u32>().write_unaligned(attrs);
            }
        }
        if state.privileges != next {
            state.privileges = next;
            state.touch();
        }
        Ok(complete)
    })())
}

pub unsafe extern "win64" fn AdjustTokenGroups(
    token: HANDLE,
    reset: BOOL,
    new: *const u8,
    cap: u32,
    previous: *mut u8,
    returned: *mut u32,
) -> BOOL {
    adjusted((|| {
        let needed = TOKEN_ADJUST_GROUPS | if previous.is_null() { 0 } else { TOKEN_QUERY };
        let object = TokenObj::resolve(token, needed)?;
        let requests = if reset == 0 {
            let count = u32::from_le_bytes(io::read(new)?);
            sid_list(new.wrapping_add(8), count)?
        } else {
            Vec::new()
        };
        let mut state = object.state.lock().unwrap();
        let complete = requests
            .iter()
            .all(|(id, _)| state.groups.iter().any(|(held, _)| held == id));
        let mut next = state.groups.clone();
        let mut prior = Vec::new();
        for (sid, attrs) in &mut next {
            let enable = if reset != 0 {
                *attrs & SE_GROUP_ENABLED_BY_DEFAULT != 0
            } else if let Some((_, v)) = requests.iter().find(|(wanted, _)| wanted == sid) {
                *v & SE_GROUP_ENABLED != 0
            } else {
                continue;
            };
            if enable == (*attrs & SE_GROUP_ENABLED != 0) {
                continue;
            }
            if enable && *attrs & SE_GROUP_USE_FOR_DENY_ONLY != 0 {
                return Err(ERROR_CANT_ENABLE_DENY_ONLY);
            }
            if !enable && *attrs & SE_GROUP_MANDATORY != 0 {
                return Err(ERROR_CANT_DISABLE_MANDATORY);
            }
            if *attrs & SE_GROUP_INTEGRITY != 0 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            prior.push((sid.clone(), *attrs));
            *attrs ^= SE_GROUP_ENABLED;
        }
        let need = 8 + prior.iter().map(|(s, _)| 16 + s.len()).sum::<usize>();
        previous_slots(previous, cap, returned, need)?;
        if !previous.is_null() {
            super::write_token_groups(&prior, previous, cap, returned);
        }
        if state.groups != next {
            state.groups = next;
            state.touch();
        }
        Ok(complete)
    })())
}

pub unsafe extern "win64" fn CreateRestrictedToken(
    existing: HANDLE,
    flags: u32,
    disabled_count: u32,
    disabled: *const u8,
    deleted_count: u32,
    deleted: *const u8,
    restricted_count: u32,
    restricted: *const u8,
    out: *mut HANDLE,
) -> BOOL {
    io::boolean((|| {
        if flags & !0xf != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let object = TokenObj::resolve(existing, TOKEN_DUPLICATE)?;
        io::output(out)?;
        let disable = sid_list(disabled, disabled_count)?;
        let remove = if flags & 1 == 0 {
            luid_list(deleted, deleted_count)?
        } else {
            Vec::new()
        };
        let limit = sid_list(restricted, restricted_count)?;
        // Windows ignores SANDBOX_INERT for callers other than LocalSystem
        // and TrustedInstaller. The standalone guest is neither identity.
        let mut state = object.snapshot();
        if flags & 4 != 0 {
            state.limit_to_user();
        }
        if !limit.is_empty() {
            state.write_restricted =
                flags & 8 != 0 && (state.restricted.is_empty() || state.write_restricted);
        }
        for (sid, _) in &disable {
            if *sid == token_user_sid() {
                state.user_attrs = SE_GROUP_USE_FOR_DENY_ONLY;
            } else if let Some((_, attrs)) = state.groups.iter_mut().find(|(group, _)| group == sid)
            {
                if *attrs & SE_GROUP_INTEGRITY != 0 {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                *attrs &= !(SE_GROUP_ENABLED | SE_GROUP_ENABLED_BY_DEFAULT | 8/* SE_GROUP_OWNER */);
                *attrs |= SE_GROUP_USE_FOR_DENY_ONLY;
            }
        }
        // DISABLE_MAX_PRIVILEGE preserves SeChangeNotifyPrivilege only.
        state.privileges.retain(|(id, _)| {
            if flags & 1 != 0 {
                *id == 23
            } else {
                !remove.iter().any(|(removed, _)| removed == id)
            }
        });
        if !limit.is_empty() {
            let constrained: Vec<_> = limit
                .into_iter()
                .filter(|(sid, _)| {
                    state.restricted.is_empty()
                        || state.restricted.iter().any(|(old, _)| old == sid)
                })
                .map(|(sid, _)| {
                    (
                        sid,
                        SE_GROUP_ENABLED | SE_GROUP_ENABLED_BY_DEFAULT | SE_GROUP_MANDATORY,
                    )
                })
                .collect();
            // An empty intersection may never restore unrestricted access.
            if constrained.is_empty() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            state.restricted = constrained;
        }
        state.filtered = true;
        let copy = object.duplicate(object.token_type, object.imp_level, object.access, state);
        let handle = handles::insert(copy);
        if let Err(e) = io::write(out.cast(), &(handle as usize).to_le_bytes()) {
            handles::close(handle);
            return Err(e);
        }
        Ok(())
    })())
}

unsafe fn default_acl(ptr: *const u8) -> Result<Vec<u8>, u32> {
    if ptr.is_null() {
        return Ok(Vec::new());
    }
    let header = io::read::<8>(ptr)?;
    let size = u16::from_le_bytes([header[2], header[3]]) as usize;
    if size < 8 {
        return Err(ERROR_INVALID_ACL);
    }
    io::check(ptr as usize, size, false)?;
    let mut bytes = vec![0; size];
    crate::kernel32::memory::read_guest_io_bytes(ptr, &mut bytes).map_err(|_| ERROR_NOACCESS)?;
    if bytes[..8] != header || super::IsValidAcl(bytes.as_ptr()) == FALSE {
        return Err(ERROR_INVALID_ACL);
    }
    Ok(bytes)
}

pub unsafe extern "win64" fn SetTokenInformation(
    token: HANDLE,
    class: u32,
    data: *const u8,
    len: u32,
) -> BOOL {
    io::boolean((|| {
        let access = if class == 12 {
            TOKEN_ADJUST_SESSIONID
        } else {
            TOKEN_ADJUST_DEFAULT
        };
        let object = TokenObj::resolve(token, access)?;
        let size = match class {
            4..=6 | 17 => 8,
            12 | 24 | 26 | 27 => 4,
            25 => 16,
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        if len < size {
            return Err(ERROR_BAD_LENGTH);
        }
        io::check(data as usize, size as usize, false)?;
        if class == 12 || class == 17 {
            // Session and origin changes need SeTcbPrivilege.
            return Err(ERROR_PRIVILEGE_NOT_HELD);
        }
        if class == 25 {
            let address = usize::from_le_bytes(io::read(data)?) as *const u8;
            let sid = read_sid(address)?;
            let attrs = u32::from_le_bytes(io::read(data.add(8))?);
            if sid.len() != 12
                || sid[..8] != [1, 1, 0, 0, 0, 0, 0, 16]
                || attrs & SE_GROUP_INTEGRITY == 0
                || attrs & !0x60 != 0
            {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let mut state = object.state.lock().unwrap();
            let old = state.integrity();
            if old.len() != 12 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let rid = |v: &[u8]| u32::from_le_bytes(v[8..12].try_into().unwrap());
            if rid(&sid) > rid(old) {
                return Err(ERROR_PRIVILEGE_NOT_HELD);
            }
            if sid != old {
                if let Some((current, _)) = state
                    .groups
                    .iter_mut()
                    .find(|(_, flags)| *flags & SE_GROUP_INTEGRITY != 0)
                {
                    *current = sid;
                    state.touch();
                }
            }
            return Ok(());
        }
        if class == 26 {
            return if u32::from_le_bytes(io::read(data)?) == 0 {
                Ok(())
            } else {
                Err(ERROR_PRIVILEGE_NOT_HELD)
            };
        }
        if class == 27 {
            let value = u32::from_le_bytes(io::read(data)?);
            if value & !3 != 0 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let mut state = object.state.lock().unwrap();
            if state.mandatory_policy & !value != 0 {
                return Err(ERROR_PRIVILEGE_NOT_HELD);
            }
            if value != state.mandatory_policy {
                state.mandatory_policy = value;
                state.touch();
            }
            return Ok(());
        }
        if class == 24 {
            // WOW64 registry/file virtualization cannot be enabled here.
            return if u32::from_le_bytes(io::read(data)?) == 0 {
                Ok(())
            } else {
                Err(ERROR_ACCESS_DENIED)
            };
        }
        let ptr = usize::from_le_bytes(io::read(data)?) as *const u8;
        let value = if class == 6 {
            default_acl(ptr)?
        } else {
            read_sid(ptr)?
        };
        let mut state = object.state.lock().unwrap();
        let target = match class {
            4 => {
                if value != token_user_sid() || state.user_attrs & SE_GROUP_USE_FOR_DENY_ONLY != 0 {
                    return Err(1307); // ERROR_INVALID_OWNER
                }
                &mut state.owner
            }
            5 => {
                if !state.groups.iter().any(|(sid, attrs)| {
                    *sid == value && *attrs & (SE_GROUP_USE_FOR_DENY_ONLY | SE_GROUP_INTEGRITY) == 0
                }) {
                    return Err(1308); // ERROR_INVALID_PRIMARY_GROUP
                }
                &mut state.primary_group
            }
            _ => &mut state.dacl,
        };
        if *target != value {
            *target = value;
            state.touch();
        }
        Ok(())
    })())
}

type Groups = [(Vec<u8>, u32)];
const HASH_SIZE: usize = 16 + 32 * 8;

fn list_bytes(groups: &Groups) -> usize {
    groups.iter().map(|(sid, _)| 16 + sid.len()).sum()
}

// All pointers point into one caller-supplied buffer. The Win64 structures
// have aligned fields, but the caller's base address may itself be unaligned.
unsafe fn write_array(out: *mut u8, slot: *mut u8, groups: &Groups, hash: bool) {
    if groups.is_empty() {
        return;
    }
    slot.cast::<u32>().write_unaligned(groups.len() as u32);
    slot.add(8).cast::<*mut u8>().write_unaligned(out);
    if hash {
        let mut entries = [0u64; 32];
        super::populate_sid_hash(&mut entries, groups);
        for (i, word) in entries.into_iter().enumerate() {
            slot.add(16 + 8 * i).cast::<u64>().write_unaligned(word);
        }
    } else {
        slot.add(4)
            .cast::<u32>()
            .write_unaligned(list_bytes(groups) as u32);
    }
    let mut data = out.add(groups.len() * 16);
    for (i, (sid, attrs)) in groups.iter().enumerate() {
        let row = out.add(i * 16);
        row.cast::<*mut u8>().write_unaligned(data);
        row.add(8).cast::<u32>().write_unaligned(*attrs);
        std::ptr::copy_nonoverlapping(sid.as_ptr(), data, sid.len());
        data = data.add(sid.len());
    }
}

pub(super) unsafe fn composite(
    object: &TokenObj,
    state: &State,
    hash: bool,
    buf: *mut u8,
    cap: u32,
    returned: *mut u32,
) -> BOOL {
    let mut groups = vec![(token_user_sid(), state.user_attrs)];
    groups.extend(state.groups.iter().cloned());
    let header = if hash { 88 + HASH_SIZE * 3 } else { 56 };
    let restricted_at = (header + list_bytes(&groups)).next_multiple_of(8);
    let privileges_at = (restricted_at + list_bytes(&state.restricted)).next_multiple_of(8);
    let data_len = state.privileges.len() * 12;
    let need = privileges_at + data_len + if hash { 4 } else { 0 };
    returned.write_unaligned(need as u32);
    if buf.is_null() || (cap as usize) < need {
        return super::err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    std::ptr::write_bytes(buf, 0, need);
    let mut privs = buf.add(privileges_at);
    if hash {
        for i in 0..3 {
            let ptr = buf.add(88 + i * HASH_SIZE);
            let offset = [0, 8, 64][i];
            buf.add(offset).cast::<*mut u8>().write_unaligned(ptr);
        }
        write_array(buf.add(header), buf.add(88), &groups, true);
        write_array(
            buf.add(restricted_at),
            buf.add(88 + HASH_SIZE),
            &state.restricted,
            true,
        );
        buf.add(16).cast::<*mut u8>().write_unaligned(privs);
        buf.add(24).cast::<u64>().write_unaligned(object.auth_id);
        buf.add(32).cast::<u32>().write_unaligned(object.token_type);
        buf.add(36).cast::<u32>().write_unaligned(object.imp_level);
        buf.add(40)
            .cast::<u32>()
            .write_unaligned(state.mandatory_policy);
        privs
            .cast::<u32>()
            .write_unaligned(state.privileges.len() as u32);
        privs = privs.add(4);
    } else {
        write_array(buf.add(header), buf, &groups, false);
        write_array(
            buf.add(restricted_at),
            buf.add(16),
            &state.restricted,
            false,
        );
        buf.add(32)
            .cast::<u32>()
            .write_unaligned(state.privileges.len() as u32);
        buf.add(36).cast::<u32>().write_unaligned(data_len as u32);
        if data_len != 0 {
            buf.add(40).cast::<*mut u8>().write_unaligned(privs);
        }
        buf.add(48).cast::<u64>().write_unaligned(object.auth_id);
    }
    for (i, &(id, attrs)) in state.privileges.iter().enumerate() {
        privs.add(i * 12).cast::<u64>().write_unaligned(id);
        privs.add(i * 12 + 8).cast::<u32>().write_unaligned(attrs);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        AccessCheck, CheckTokenMembership, DuplicateTokenEx, GetTokenInformation,
        IsTokenRestricted, OpenThreadToken, RevertToSelf,
    };
    use std::ptr::{null, null_mut};

    fn local() -> HANDLE {
        handles::insert(crate::advapi32::new_token_obj(
            TOKEN_IMPERSONATION,
            2,
            0xf01ff,
        ))
    }

    unsafe fn query(token: HANDLE, class: u32, out: &mut [u8]) -> usize {
        let mut need = 0;
        assert_eq!(
            GetTokenInformation(token, class, out.as_mut_ptr(), out.len() as u32, &mut need),
            TRUE
        );
        need as usize
    }

    #[test]
    fn privilege_adjustment_is_atomic_and_duplicate_state_is_independent() {
        unsafe {
            let h = local();
            let mut copy = null_mut();
            assert_eq!(
                DuplicateTokenEx(h, 0, null_mut(), 2, TOKEN_IMPERSONATION, &mut copy),
                TRUE
            );
            let mut request = [0u8; 17];
            request[1] = 1;
            request[5] = 23;
            let mut prior = [0xa5u8; 18];
            let mut size = 0;
            let prev = prior.as_mut_ptr().add(1).cast();
            let new = request.as_ptr().add(1).cast();
            let before = crate::advapi32::token_modified_id(copy).unwrap();
            assert_eq!(
                AdjustTokenPrivileges(copy, FALSE, new, 15, prev, &mut size),
                FALSE
            );
            assert_eq!(size, 16);
            assert_eq!(prior, [0xa5; 18]);
            assert_eq!(before, crate::advapi32::token_modified_id(copy).unwrap());
            assert_eq!(
                AdjustTokenPrivileges(copy, FALSE, new, 16, prev, &mut size),
                TRUE
            );
            assert_eq!(crate::teb::last_error(), 0);
            assert_eq!(
                (prior[0], prior[1], prior[5], prior[13], prior[17]),
                (0xa5, 1, 23, 3, 0xa5)
            );
            assert_ne!(before, crate::advapi32::token_modified_id(copy).unwrap());
            let mut data = [0u8; 17];
            assert_eq!(query(copy, 3, &mut data[1..]), 16);
            assert_eq!(data[13], 1);
            assert_eq!(query(h, 3, &mut data[1..]), 16);
            assert_eq!(data[13], 3);
            request[13] = 4;
            let new = request.as_ptr().add(1).cast();
            assert_eq!(
                AdjustTokenPrivileges(copy, FALSE, new, 16, prev, &mut size),
                TRUE
            );
            assert_eq!(size, 4);
            assert_eq!(query(copy, 3, &mut data[1..]), 4);
            assert_eq!(data[1], 0);
            request[13] = 2;
            let new = request.as_ptr().add(1).cast();
            assert_eq!(
                AdjustTokenPrivileges(copy, FALSE, new, 16, prev, &mut size),
                TRUE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_ALL_ASSIGNED);
            assert!(handles::close(h));
            assert!(handles::close(copy));
        }
    }

    #[test]
    fn restricting_sids_are_required_in_access_checks_and_copied_to_both_layouts() {
        unsafe {
            let original = local();
            let mut limited = null_mut();
            let world = crate::advapi32::build_sid(1, &[0]);
            let users = token_primary_group_sid();
            let mut row = [0u8; 17];
            let p = row.as_mut_ptr().add(1);
            p.cast::<*const u8>().write_unaligned(users.as_ptr());
            assert_eq!(
                CreateRestrictedToken(original, 0, 0, null(), 0, null(), 1, p, &mut limited),
                TRUE
            );
            assert_eq!(IsTokenRestricted(original), FALSE);
            assert_eq!(IsTokenRestricted(limited), TRUE);
            let mut member = TRUE;
            assert_eq!(
                CheckTokenMembership(limited, world.as_ptr().cast(), &mut member),
                TRUE
            );
            assert_eq!(member, FALSE);
            assert_eq!(
                CheckTokenMembership(limited, users.as_ptr().cast(), &mut member),
                TRUE
            );
            assert_eq!(member, TRUE);
            let mut data = [0u8; 2049];
            for class in [13, 22] {
                query(limited, class, &mut data[1..]);
                let base = data.as_ptr().add(1);
                let slot = if class == 13 {
                    base.add(16)
                } else {
                    base.add(8).cast::<*const u8>().read_unaligned()
                };
                assert_eq!(slot.cast::<u32>().read_unaligned(), 1);
                let entries = slot.add(8).cast::<*const u8>().read_unaligned();
                assert_eq!(
                    read_sid(entries.cast::<*const u8>().read_unaligned()).unwrap(),
                    users
                );
            }
            let descriptor = crate::advapi32::sddl::parse_sddl("O:SYG:BAD:(A;;GR;;;WD)").unwrap();
            let mut output = [0; 20];
            let mut n = 20;
            let mut mask = !0;
            let mut allowed = TRUE;
            let mapping = [1u32, 2, 4, 7];
            for (h, expected) in [(original, TRUE), (limited, FALSE)] {
                assert_eq!(
                    AccessCheck(
                        descriptor.as_ptr(),
                        h,
                        1,
                        mapping.as_ptr().cast(),
                        output.as_mut_ptr(),
                        &mut n,
                        &mut mask,
                        &mut allowed
                    ),
                    TRUE
                );
                assert_eq!(allowed, expected);
            }
            assert!(handles::close(limited));
            assert!(handles::close(original));
        }
    }

    #[test]
    fn group_changes_preserve_mandatory_and_deny_only_constraints() {
        unsafe {
            let h = local();
            let world = crate::advapi32::build_sid(1, &[0]);
            let mut groups = [0u8; 25];
            let base = groups.as_mut_ptr().add(1);
            base.cast::<u32>().write_unaligned(1);
            base.add(8)
                .cast::<*const u8>()
                .write_unaligned(world.as_ptr());
            assert_eq!(
                AdjustTokenGroups(h, FALSE, base, 0, null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_CANT_DISABLE_MANDATORY);
            let mut limited = null_mut();
            assert_eq!(
                CreateRestrictedToken(h, 0, 1, base.add(8), 0, null(), 0, null(), &mut limited),
                TRUE
            );
            base.add(16).cast::<u32>().write_unaligned(SE_GROUP_ENABLED);
            assert_eq!(
                AdjustTokenGroups(limited, FALSE, base, 0, null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_CANT_ENABLE_DENY_ONLY);
            assert_eq!(
                AdjustTokenGroups(limited, TRUE, null(), 0, null_mut(), null_mut()),
                TRUE
            );
            let mut member = TRUE;
            assert_eq!(
                CheckTokenMembership(limited, world.as_ptr().cast(), &mut member),
                TRUE
            );
            assert_eq!(member, FALSE);
            assert!(handles::close(h));
            assert!(handles::close(limited));
        }
    }

    #[test]
    fn thread_binding_shares_defaults_but_never_opens_an_anonymous_token() {
        unsafe {
            let token = local();
            let thread = handles::CURRENT_THREAD;
            assert_eq!(SetThreadToken(&thread, token), TRUE);
            let mut observed = null_mut();
            assert_eq!(OpenThreadToken(thread, 8, FALSE, &mut observed), TRUE);
            let world = crate::advapi32::build_sid(1, &[0]);
            let mut raw = [0u8; 9];
            let data = raw.as_mut_ptr().add(1);
            data.cast::<*const u8>().write_unaligned(world.as_ptr());
            assert_eq!(SetTokenInformation(token, 5, data, 7), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_BAD_LENGTH);
            assert_eq!(SetTokenInformation(token, 5, data, 8), TRUE);
            let mut bytes = [0u8; 64];
            assert_eq!(query(observed, 5, &mut bytes[1..]), 8 + world.len());
            assert_eq!(&bytes[9..9 + world.len()], world);
            let acl = [2u8, 0, 12, 0, 0, 0, 0, 0, 0x12, 0x34, 0x56, 0x78];
            data.cast::<*const u8>().write_unaligned(acl.as_ptr());
            assert_eq!(SetTokenInformation(token, 6, data, 8), TRUE);
            assert_eq!(query(observed, 6, &mut bytes[1..]), 20);
            assert_eq!(&bytes[9..21], &acl);
            assert!(handles::close(observed));
            assert!(handles::close(token));
            assert_eq!(SetThreadToken(null(), null_mut()), TRUE);
            assert_eq!(ImpersonateAnonymousToken(thread), TRUE);
            assert_eq!(OpenThreadToken(thread, 8, TRUE, &mut observed), FALSE);
            assert_eq!(crate::teb::last_error(), 1347);
            assert_eq!(RevertToSelf(), TRUE);
            assert_eq!(ImpersonateSelf(4), FALSE);
            assert_eq!(ImpersonateSelf(2), TRUE);
            assert_eq!(OpenThreadToken(thread, 8, TRUE, &mut observed), TRUE);
            assert!(handles::close(observed));
            assert_eq!(RevertToSelf(), TRUE);
        }
    }

    #[test]
    fn integrity_can_only_decrease_and_write_restrictions_preserve_reads() {
        unsafe {
            let token = local();
            let low = crate::advapi32::build_sid(16, &[0x1000]);
            let high = crate::advapi32::build_sid(16, &[0x3000]);
            let label = |sid: &[u8]| {
                let mut bytes = [0u8; 17];
                let p = bytes.as_mut_ptr().add(1);
                p.cast::<*const u8>().write_unaligned(sid.as_ptr());
                p.add(8).cast::<u32>().write_unaligned(0x20);
                SetTokenInformation(token, 25, p, 16)
            };
            assert_eq!(label(&low), TRUE);
            assert_eq!(label(&high), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_PRIVILEGE_NOT_HELD);
            let mut info = [0u8; 32];
            assert_eq!(query(token, 25, &mut info), 28);
            assert_eq!(&info[16..28], low.as_slice());
            let users = token_primary_group_sid();
            let mut row = [0u8; 16];
            row.as_mut_ptr()
                .cast::<*const u8>()
                .write_unaligned(users.as_ptr());
            let mut limited = null_mut();
            assert_eq!(
                CreateRestrictedToken(
                    token,
                    14,
                    0,
                    null(),
                    0,
                    null(),
                    1,
                    row.as_ptr(),
                    &mut limited
                ),
                TRUE
            );
            let descriptor = crate::advapi32::sddl::parse_sddl("O:SYG:BAD:(A;;GA;;;WD)").unwrap();
            let map = [1u32, 2, 4, 7];
            for (requested, expected) in [(1, TRUE), (2, FALSE), (3, FALSE), (4, TRUE)] {
                let mut granted = 0;
                let mut allowed = 0;
                let mut bytes = [0u8; 20];
                let mut size = 20;
                assert_eq!(
                    AccessCheck(
                        descriptor.as_ptr(),
                        limited,
                        requested,
                        map.as_ptr().cast(),
                        bytes.as_mut_ptr(),
                        &mut size,
                        &mut granted,
                        &mut allowed
                    ),
                    TRUE
                );
                assert_eq!(allowed, expected);
            }
            assert!(handles::close(limited));
            assert!(handles::close(token));
        }
    }
}
