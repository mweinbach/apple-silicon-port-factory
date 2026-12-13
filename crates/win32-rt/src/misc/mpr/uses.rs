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

pub(in crate::misc) fn remove(name: &str, force: DWORD) -> DWORD {
    let mut state = mpr_state().lock().unwrap();
    let Some(key) = matching_key(&state, name) else {
        return NERR_USE_NOT_FOUND;
    };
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
