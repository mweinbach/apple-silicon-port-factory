//! Guest redirector views shared by WNet and NetUse. No SMB traffic.

use super::*;

pub(in crate::misc) struct Mapping {
    pub local: String,
    pub remote: String,
    pub assignment: DWORD,
    pub count: DWORD,
    pub user: String,
    pub domain: String,
}

pub(in crate::misc) const NERR_USE_NOT_FOUND: DWORD = 2250;
pub(in crate::misc) const NERR_BAD_ASG_TYPE: DWORD = 2251;

pub(in crate::misc) fn add(
    local: String,
    remote: String,
    assignment: DWORD,
    user: Option<String>,
) -> DWORD {
    let Some(path) = UncPath::parse(&remote) else {
        return WN_BAD_NETNAME;
    };
    let Some(share) = path.share else {
        return WN_BAD_NETNAME;
    };
    if !path.suffix.is_empty() {
        return WN_BAD_NETNAME;
    }
    let is_ipc = share.eq_ignore_ascii_case("IPC$");
    if is_ipc && !local.is_empty() {
        return NERR_BAD_ASG_TYPE;
    }
    let kind = match assignment {
        0 if !is_ipc => RESOURCETYPE_DISK,
        1 if !is_ipc => RESOURCETYPE_PRINT,
        3 if is_ipc => RESOURCETYPE_ANY,
        DWORD::MAX => RESOURCETYPE_ANY,
        _ => return NERR_BAD_ASG_TYPE,
    };
    match add_connection_impl(
        kind,
        Some(local),
        Some(remote),
        None,
        None,
        user,
        CONNECT_TEMPORARY,
        true,
    ) {
        Ok(_) => WN_SUCCESS,
        Err(WN_BAD_DEV_TYPE) => NERR_BAD_ASG_TYPE,
        Err(code) => code,
    }
}

fn matching_key(state: &MprState, name: &str) -> Option<String> {
    let key = canonical_key(name);
    if state.active.contains_key(&key) {
        return Some(key);
    }
    state
        .active
        .iter()
        .find(|(_, row)| row.remote_name.eq_ignore_ascii_case(name))
        .map(|(key, _)| key.clone())
}

// Bind another drive to an existing guest disk session. Check both the
// source and the destination under the lock so cancellation cannot race us.
pub(in crate::misc) fn alias_disk(
    drive: &str,
    remote: &str,
    user: Option<&str>,
    provider: &str,
) -> DWORD {
    let mut state = mpr_state().lock().unwrap();
    let key = canonical_key(drive);
    if !is_valid_drive_device(drive) {
        return WN_BAD_LOCALNAME;
    }
    if state.active.contains_key(&key) {
        return WN_ALREADY_CONNECTED;
    }
    if state
        .remembered
        .get(&key)
        .is_some_and(|row| !row.remote_name.eq_ignore_ascii_case(remote))
    {
        return WN_DEVICE_ALREADY_REMEMBERED;
    }
    let Some(mut source) = state
        .active
        .values()
        .find(|row| {
            row.resource_type == RESOURCETYPE_DISK
                && row.remote_name.eq_ignore_ascii_case(remote)
                && row
                    .user_name
                    .as_deref()
                    .unwrap_or_default()
                    .eq_ignore_ascii_case(user.unwrap_or_default())
        })
        .cloned()
    else {
        return WN_NOT_CONNECTED;
    };
    source.local_name = Some(key.clone());
    source.lifetime = std::sync::Arc::new(());
    source.provider = provider.to_owned();
    source.use_count = 1;
    state.active.insert(key, source);
    WN_SUCCESS
}

pub(in crate::misc) fn remove_disks_matching(matches: impl Fn(&str) -> bool) -> DWORD {
    let mut state = mpr_state().lock().unwrap();
    let before = state.active.len();
    state
        .active
        .retain(|_, row| row.resource_type != RESOURCETYPE_DISK || !matches(&row.remote_name));
    if before == state.active.len() {
        WN_NOT_CONNECTED
    } else {
        WN_SUCCESS
    }
}

pub(in crate::misc) fn remove(name: &str, force: DWORD) -> DWORD {
    remove_if_remote(name, force, None)
}

// A provider may have inspected the mapping before acquiring this lock.
// Don't cancel a different share that has since reused the drive letter.
pub(in crate::misc) fn remove_if_remote(name: &str, force: DWORD, remote: Option<&str>) -> DWORD {
    let mut state = mpr_state().lock().unwrap();
    let Some(key) = matching_key(&state, name) else {
        return NERR_USE_NOT_FOUND;
    };
    if remote.is_some_and(|r| !state.active[&key].remote_name.eq_ignore_ascii_case(r)) {
        return NERR_USE_NOT_FOUND;
    }
    if force != 2 {
        if let Some(row) = state.active.get_mut(&key).filter(|row| row.use_count > 1) {
            row.use_count -= 1;
            return WN_SUCCESS;
        }
    }
    state.active.remove(&key);
    WN_SUCCESS
}

pub(in crate::misc) fn mappings(name: Option<&str>) -> Vec<Mapping> {
    let state = mpr_state().lock().unwrap();
    let key = name.and_then(|name| matching_key(&state, name));
    state
        .active
        .iter()
        .filter(|(id, _)| name.is_none() || key.as_ref() == Some(*id))
        .map(|(_, row)| {
            let identity = row.user_name.as_deref().unwrap_or_default();
            let (domain, user) = identity.split_once('\\').unwrap_or(("", identity));
            let ipc = UncPath::parse(&row.remote_name)
                .and_then(|p| p.share)
                .is_some_and(|s| s.eq_ignore_ascii_case("IPC$"));
            Mapping {
                local: row.local_name.clone().unwrap_or_default(),
                remote: row.remote_name.clone(),
                assignment: if ipc {
                    3
                } else if row.resource_type == RESOURCETYPE_PRINT {
                    1
                } else {
                    0
                },
                count: row.use_count,
                user: user.to_owned(),
                domain: domain.to_owned(),
            }
        })
        .collect()
}
