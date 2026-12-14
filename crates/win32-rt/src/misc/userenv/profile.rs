//! Standalone guest profile ownership and Group Policy notifications.
//! See Wine 12.0-rc2 dlls/userenv/userenv_main.c, include/userenv.h.
//! Copyright 2006 Mike McCormack for CodeWeavers, 2008 Google (Lei Zhang).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::handles::{self, Event, KObject, MutexObj};
use crate::kernel32::threads;
use crate::types::{
    E_INVALIDARG, E_NOTIMPL, HRESULT, WAIT_ABANDONED_0, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use std::sync::{Arc, LazyLock, Mutex, Weak};

struct Profile {
    sid: String,
    key: Weak<dyn KObject>,
}

static LOADED: LazyLock<Mutex<BTreeMap<usize, Profile>>> = LazyLock::new(Mutex::default);

unsafe fn read<const N: usize>(p: *const u8) -> Result<[u8; N], u32> {
    if p.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(p as usize, N, false) {
        return Err(ERROR_NOACCESS);
    }
    let mut bytes = [0; N];
    memory::read_guest_io_bytes(p, &mut bytes).map_err(|_| ERROR_NOACCESS)?;
    Ok(bytes)
}

unsafe fn text(ptr: *const u8, wide: bool) -> Result<String, u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let units = if wide {
        memory::read_terminated_bytes::<2>(ptr as usize, MAX_CHARS)?
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect()
    } else {
        let bytes = memory::read_terminated_bytes::<1>(ptr as usize, MAX_CHARS)?;
        crate::kernel32::string::mb_to_wide(0, 8, &bytes)?
    };
    String::from_utf16(&units).map_err(|_| ERROR_NO_UNICODE_TRANSLATION)
}

unsafe fn load(token: HANDLE, info: *mut u8, wide: bool) -> Result<(), u32> {
    if u32::from_le_bytes(read(info)?) != 56 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let fields = read::<48>(info)?;
    let flags = u32::from_le_bytes(fields[4..8].try_into().unwrap());
    if flags & !3 != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let ptr = |offset: usize| {
        usize::from_le_bytes(fields[offset..offset + 8].try_into().unwrap()) as *const u8
    };
    let name = text(ptr(8), wide)?;
    if name.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let output = info.wrapping_add(48);
    if !memory::guest_io_accessible(output as usize, 8, true) {
        return Err(ERROR_NOACCESS);
    }
    let sid = token_sid(token)?;
    let mut filtered = 0u32;
    let mut used = 0;
    if reg::GetTokenInformation(token, 21, (&mut filtered as *mut u32).cast(), 4, &mut used)
        == FALSE
    {
        return Err(teb::last_error());
    }
    if filtered != 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let profile = user_profile(token)?;
    let expected = process::get_env("USERNAME")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| profile.rsplit('\\').next().unwrap_or_default().to_owned());
    if Environment::key(&name) != Environment::key(&expected) {
        return Err(1317); // ERROR_NO_SUCH_USER
    }
    if !matches!(profile.as_bytes(), [drive,b':',b'\\',..] if drive.is_ascii_alphabetic()) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if flags & 2 != 0
        || !ptr(40).is_null()
        || !ptr(32).is_null()
        || !ptr(24).is_null()
        || (!ptr(16).is_null() && !text(ptr(16), wide)?.eq_ignore_ascii_case(&profile))
    {
        log::warn!("LoadUserProfile: only the current local guest profile can be loaded");
        return Err(ERROR_NOT_SUPPORTED);
    }
    // The current guest's local profile is already loaded. Hand out a
    // closable key for it rather than publishing the predefined pseudo-key.
    let mut key = null_mut();
    let result = reg::RegOpenCurrentUser(0x000f003f, &mut key);
    if result != ERROR_SUCCESS {
        return Err(result);
    }
    let Some(object) = handles::get(key) else {
        reg::RegCloseKey(key);
        return Err(ERROR_INVALID_HANDLE);
    };
    if memory::write_guest_io_bytes(output, &(key as usize).to_le_bytes()).is_err() {
        reg::RegCloseKey(key);
        return Err(ERROR_NOACCESS);
    }
    let mut loaded = LOADED.lock().unwrap();
    loaded.retain(|_, p| p.key.strong_count() != 0);
    loaded.insert(
        key as usize,
        Profile {
            sid,
            key: Arc::downgrade(&object),
        },
    );
    Ok(())
}

pub unsafe extern "win64" fn LoadUserProfileA(token: HANDLE, info: *mut u8) -> BOOL {
    load(token, info, false).map_or_else(fail, |_| TRUE)
}
pub unsafe extern "win64" fn LoadUserProfileW(token: HANDLE, info: *mut u8) -> BOOL {
    load(token, info, true).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn UnloadUserProfile(token: HANDLE, profile: HANDLE) -> BOOL {
    let sid = match token_sid(token) {
        Ok(sid) => sid,
        Err(e) => return fail(e),
    };
    let Some(current) = handles::get(profile) else {
        return fail(ERROR_INVALID_HANDLE);
    };
    let mut loaded = LOADED.lock().unwrap();
    let Some(owner) = loaded.get(&(profile as usize)) else {
        return fail(ERROR_INVALID_HANDLE);
    };
    if !owner.key.ptr_eq(&Arc::downgrade(&current)) {
        return fail(ERROR_INVALID_HANDLE);
    }
    if owner.sid != sid {
        return fail(ERROR_ACCESS_DENIED);
    }
    let status = reg::RegCloseKey(profile);
    if status != ERROR_SUCCESS {
        return fail(status);
    }
    loaded.remove(&(profile as usize));
    TRUE
}

pub unsafe extern "win64" fn CreateAppContainerProfile(
    name: LPCWSTR,
    display: LPCWSTR,
    description: LPCWSTR,
    capabilities: *const u8,
    count: u32,
    sid: *mut *mut u8,
) -> HRESULT {
    let Ok(name) = text(name.cast(), true) else {
        return E_INVALIDARG;
    };
    if name.is_empty()
        || name.encode_utf16().count() > 64
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
        || text(display.cast(), true).is_err()
        || text(description.cast(), true).is_err()
        || sid.is_null()
        || !memory::guest_io_accessible(sid as usize, 8, true)
        || (count != 0
            && (count > 4096
                || !memory::guest_io_accessible(capabilities as usize, count as usize * 16, false)))
    {
        return E_INVALIDARG;
    }
    // A registry folder alone cannot provide an isolated application token,
    // a capability set, AppContainer ACLs and the corresponding private store.
    log::warn!("CreateAppContainerProfile: no isolated token or private store (E_NOTIMPL)");
    E_NOTIMPL
}

#[derive(Default)]
struct Policy {
    events: Vec<Weak<Event>>,
    held: Vec<usize>,
    pending: bool,
}

impl Policy {
    fn listeners(&mut self) -> Vec<Arc<Event>> {
        self.events.retain(|e| e.strong_count() != 0);
        self.events.iter().filter_map(Weak::upgrade).collect()
    }
}

static POLICIES: LazyLock<Mutex<[Policy; 2]>> = LazyLock::new(Mutex::default);
static SECTIONS: LazyLock<[Arc<MutexObj>; 2]> =
    LazyLock::new(|| std::array::from_fn(|_| Arc::new(MutexObj::new(0, 0, None))));

pub unsafe extern "win64" fn RegisterGPNotification(event: HANDLE, machine: BOOL) -> BOOL {
    let Some(event) = handles::get_as::<Event>(event) else {
        return fail(ERROR_INVALID_HANDLE);
    };
    let mut policies = POLICIES.lock().unwrap();
    let policy = &mut policies[(machine != 0) as usize];
    let weak = Arc::downgrade(&event);
    policy.events.retain(|e| e.strong_count() != 0);
    if !policy.events.iter().any(|slot| slot.ptr_eq(&weak)) {
        if policy.events.try_reserve(1).is_err() {
            return fail(ERROR_NOT_ENOUGH_MEMORY);
        }
        policy.events.push(weak);
    }
    TRUE
}

pub unsafe extern "win64" fn UnregisterGPNotification(event: HANDLE) -> BOOL {
    let Some(event) = handles::get_as::<Event>(event) else {
        return fail(ERROR_INVALID_HANDLE);
    };
    let weak = Arc::downgrade(&event);
    let mut found = false;
    for policy in POLICIES.lock().unwrap().iter_mut() {
        policy.events.retain(|slot| {
            let equal = slot.ptr_eq(&weak);
            found |= equal;
            !equal && slot.strong_count() != 0
        });
    }
    if found {
        TRUE
    } else {
        fail(ERROR_NOT_FOUND)
    }
}

// Called while the registry lock is held. Only collect live subscriptions
// here. The registry signals them once it has released its own lock.
pub(crate) fn policy_events(paths: &[&str]) -> Vec<Arc<Event>> {
    let mut affected = [false; 2];
    for path in paths {
        let Some((root, sub)) = path.split_once('\\') else {
            continue;
        };
        let scope = match root {
            "hkcu" => 0,
            "hklm" => 1,
            _ => continue,
        };
        if [
            r"software\policies",
            r"software\microsoft\windows\currentversion\policies",
        ]
        .iter()
        .any(|base| sub == *base || sub.strip_prefix(*base).is_some_and(|s| s.starts_with('\\')))
        {
            affected[scope] = true;
        }
    }
    let mut result = Vec::new();
    if affected.iter().any(|&a| a) {
        let mut policies = POLICIES.lock().unwrap();
        for (changed, p) in affected.into_iter().zip(policies.iter_mut()) {
            if !changed {
                continue;
            }
            if p.held.is_empty() {
                result.extend(p.listeners());
            } else {
                p.pending = true;
            }
        }
    }
    result
}

pub unsafe extern "win64" fn EnterCriticalPolicySection(machine: BOOL) -> HANDLE {
    let index = (machine != 0) as usize;
    let handle = handles::insert(SECTIONS[index].clone());
    let result = threads::WaitForSingleObject(handle, 600_000);
    if !matches!(result, WAIT_OBJECT_0 | WAIT_ABANDONED_0) {
        handles::close(handle);
        if result == WAIT_TIMEOUT {
            teb::set_last_error(ERROR_TIMEOUT);
        }
        return null_mut();
    }
    let mut policies = POLICIES.lock().unwrap();
    let policy = &mut policies[index];
    if result == WAIT_ABANDONED_0 {
        policy.held.clear();
    }
    policy.held.push(handle as usize);
    handle
}

pub unsafe extern "win64" fn LeaveCriticalPolicySection(handle: HANDLE) -> BOOL {
    let Some(object) = handles::get_as::<MutexObj>(handle) else {
        return fail(ERROR_INVALID_HANDLE);
    };
    let Some(index) = SECTIONS.iter().position(|s| Arc::ptr_eq(s, &object)) else {
        return fail(ERROR_INVALID_HANDLE);
    };
    let mut policies = POLICIES.lock().unwrap();
    let policy = &mut policies[index];
    let Some(slot) = policy.held.iter().position(|&key| key == handle as usize) else {
        return fail(ERROR_INVALID_HANDLE);
    };
    if threads::ReleaseMutex(handle) == FALSE {
        return FALSE;
    }
    policy.held.swap_remove(slot);
    let signal = if policy.held.is_empty() && std::mem::take(&mut policy.pending) {
        policy.listeners()
    } else {
        Vec::new()
    };
    drop(policies);
    handles::close(handle);
    for event in signal {
        event.set();
    }
    TRUE
}

pub unsafe extern "win64" fn GetAppliedGPOListW(
    flags: u32,
    machine: LPCWSTR,
    sid: *const u8,
    extension: *const u8,
    list: *mut *mut u8,
) -> u32 {
    if flags & !1 != 0 || list.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !machine.is_null() {
        let name = match text(machine.cast(), true) {
            Ok(name) => name,
            Err(e) => return e,
        };
        let name = name.trim_start_matches('\\');
        if !name.is_empty()
            && name != "."
            && !name.eq_ignore_ascii_case("localhost")
            && !name.eq_ignore_ascii_case(&crate::config::app_config().computer_name)
        {
            return 53; // ERROR_BAD_NETPATH
        }
    }
    if flags == 0 && !sid.is_null() {
        let Ok(header) = read::<8>(sid) else {
            return 1337;
        };
        if header[0] != 1 || header[1] > 15 {
            return 1337;
        }
        let local = reg::token_user_sid();
        if header[1] != local[1] {
            return 1317;
        }
        let mut bytes = vec![0u8; local.len()];
        if !memory::guest_io_accessible(sid as usize, bytes.len(), false)
            || memory::read_guest_io_bytes(sid, &mut bytes).is_err()
        {
            return ERROR_NOACCESS;
        }
        if bytes != local {
            return 1317;
        }
    }
    if !extension.is_null() && !memory::guest_io_accessible(extension as usize, 16, false) {
        return ERROR_NOACCESS;
    }
    // Standalone workgroup: local policy registry values do not imply
    // that any domain Group Policy Objects were applied.
    if !memory::guest_io_accessible(list as usize, 8, true)
        || memory::write_guest_io_bytes(list.cast(), &[0; 8]).is_err()
    {
        return ERROR_NOACCESS;
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn profile_handle_is_real_and_owned_until_unload() {
        unsafe {
            let profile = user_profile(CURRENT_PROCESS_TOKEN).unwrap();
            let name = process::get_env("USERNAME")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| profile.rsplit('\\').next().unwrap_or_default().to_owned());
            let user = strings::to_wide_z(&name);
            let mut raw = [0u8; 58];
            let ptr = raw.as_mut_ptr().add(1);
            ptr.cast::<u32>().write_unaligned(55);
            ptr.add(8).cast::<LPCWSTR>().write_unaligned(user.as_ptr());
            let slot = ptr.add(48).cast::<HANDLE>();
            slot.write_unaligned(HKLM);
            assert_eq!(LoadUserProfileW(CURRENT_PROCESS_TOKEN, ptr), FALSE);
            assert_eq!(slot.read_unaligned(), HKLM);
            ptr.cast::<u32>().write_unaligned(56);
            assert_eq!(LoadUserProfileW(null_mut(), ptr), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(slot.read_unaligned(), HKLM);
            assert_eq!(LoadUserProfileW(CURRENT_PROCESS_TOKEN, ptr), TRUE);
            let key = slot.read_unaligned();
            assert_ne!(key, HKCU);
            let mut unrelated = null_mut();
            assert_eq!(reg::RegOpenCurrentUser(KEY_READ, &mut unrelated), 0);
            assert_eq!(UnloadUserProfile(CURRENT_PROCESS_TOKEN, unrelated), FALSE);
            assert_eq!(reg::RegCloseKey(unrelated), 0);
            assert_eq!(UnloadUserProfile(CURRENT_PROCESS_TOKEN, key), TRUE);
            assert_eq!(UnloadUserProfile(CURRENT_PROCESS_TOKEN, key), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(reg::RegCloseKey(key), ERROR_INVALID_HANDLE);
            assert_eq!((raw[0], raw[57]), (0, 0));
        }
    }

    #[test]
    fn user_policy_refresh_is_deferred_until_last_nested_leave() {
        unsafe {
            let event = handles::insert(Arc::new(Event::new(true, false, None)));
            assert_eq!(RegisterGPNotification(event, FALSE), TRUE);
            let first = EnterCriticalPolicySection(FALSE);
            let second = EnterCriticalPolicySection(FALSE);
            assert!(!first.is_null() && !second.is_null());
            assert_ne!(first, second);
            // Ensure shared `HKCU\Software\Policies` parent is non-volatile first
            // so creating the volatile leaf does not poison `Policies` for other tests.
            let policies_parent = strings::to_wide_z(r"Software\Policies");
            let mut parent_key = null_mut();
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKCU,
                    policies_parent.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x000f003f,
                    null_mut(),
                    &mut parent_key,
                    null_mut()
                ),
                0
            );
            assert_eq!(reg::RegCloseKey(parent_key), 0);

            let name = strings::to_wide_z(r"Software\Policies\ServicesPolicyNotification");
            let mut key = null_mut();
            let mut created = 0;
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKCU,
                    name.as_ptr(),
                    0,
                    null_mut(),
                    1,
                    0x000f003f,
                    null_mut(),
                    &mut key,
                    &mut created
                ),
                0
            );
            assert_eq!(created, 1);
            assert_eq!(
                reg::RegSetValueExW(key, null(), 0, 4, [1, 0, 0, 0].as_ptr(), 4),
                0
            );
            assert_eq!(LeaveCriticalPolicySection(second), TRUE);
            assert_eq!(threads::WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(LeaveCriticalPolicySection(first), TRUE);
            assert_eq!(threads::WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            assert_eq!(LeaveCriticalPolicySection(first), FALSE);
            assert_eq!(UnregisterGPNotification(event), TRUE);
            assert_eq!(UnregisterGPNotification(event), FALSE);
            assert_eq!(reg::RegCloseKey(key), 0);
            assert_eq!(reg::RegDeleteKeyW(HKCU, name.as_ptr()), 0);
            assert!(handles::close(event));
        }
    }

    #[test]
    fn gpo_queries_reject_remote_and_leave_output_untouched() {
        unsafe {
            let mut list = 0x1234usize as *mut u8;
            let remote = strings::to_wide_z(r"\\unavailable-guest-system");
            assert_eq!(
                GetAppliedGPOListW(0, remote.as_ptr(), null(), null(), &mut list),
                53
            );
            assert_eq!(list as usize, 0x1234);
            assert_eq!(GetAppliedGPOListW(1, null(), null(), null(), &mut list), 0);
            assert!(list.is_null());
            assert_eq!(
                CreateAppContainerProfile(null(), null(), null(), null(), 0, &mut list),
                E_INVALIDARG
            );
            assert!(list.is_null());
            let name = strings::to_wide_z("test.container");
            list = 0x1234usize as *mut u8;
            assert_eq!(
                CreateAppContainerProfile(
                    name.as_ptr(),
                    name.as_ptr(),
                    name.as_ptr(),
                    null(),
                    0,
                    &mut list
                ),
                E_NOTIMPL
            );
            assert_eq!(list as usize, 0x1234);
        }
    }
}
