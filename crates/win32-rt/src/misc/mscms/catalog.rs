//! Guest color registry shared by the legacy ICM calls and WCS. A file
//! remains readable after deregistration. Its presence in the color directory
//! alone must not resurrect it on the next enumeration.

use super::*;

#[derive(Default)]
pub(super) struct Catalog {
    pub names: HashMap<String, String>,
    removed: HashSet<String>,
    preferred: Vec<String>,
}

impl Catalog {
    pub fn register(&mut self, name: &str) {
        let base = basename_str(name);
        let key = base.to_ascii_lowercase();
        self.removed.remove(&key);
        self.names.insert(key, base.to_string());
    }

    pub fn unregister(&mut self, key: &str) {
        self.names.remove(key);
        self.removed.insert(key.to_string());
        self.preferred.retain(|name| name != key);
    }

    fn prefer(&mut self, key: String) {
        self.preferred.retain(|name| *name != key);
        self.preferred.insert(0, key);
    }
}

pub(super) fn apply(result: &mut Vec<(String, PROFILEHEADER)>, seen: &mut HashSet<String>) {
    // Take a short snapshot before touching the guest filesystem.
    let (names, removed, preferred) = {
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        let c = &g.catalog;
        (c.names.clone(), c.removed.clone(), c.preferred.clone())
    };
    result.retain(|(name, _)| !removed.contains(&name.to_ascii_lowercase()));
    for (key, name) in names {
        if !seen.insert(key) {
            continue;
        }
        if let Some((data, _)) = load_profile_bytes_from_path(&name) {
            if is_valid_icc_profile(&data) {
                if let Some(header) = parse_header(&data) {
                    result.push((name, header));
                }
            }
        }
    }
    // Preserve file order among non-preferred profiles. Preferences are only
    // visible to callers whose filters include the named profile.
    if !preferred.is_empty() {
        result.sort_by_key(|(name, _)| {
            preferred
                .iter()
                .position(|p| name.eq_ignore_ascii_case(p))
                .unwrap_or(usize::MAX)
        });
    }
}

pub(super) fn installed(name: &str) -> Option<(String, PROFILEHEADER)> {
    let base = basename_str(name);
    collect_candidate_profiles()
        .into_iter()
        .find(|(candidate, _)| base.eq_ignore_ascii_case(candidate))
}

pub(super) fn forget(name: &str) {
    let key = basename_str(name).to_ascii_lowercase();
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.catalog.unregister(&key);
    g.settings.forget(&key);
    for profiles in g.device_associations.values_mut() {
        profiles.retain(|p| !p.eq_ignore_ascii_case(&key));
    }
}

pub(in crate::misc) fn device_has_profile(device: &str) -> bool {
    let list = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .device_associations
        .get(&device.to_ascii_lowercase())
        .cloned();
    let candidates = collect_candidate_profiles();
    if let Some(list) = list {
        return candidates
            .iter()
            .any(|(name, _)| list.iter().any(|n| name.eq_ignore_ascii_case(n)));
    }
    (device.eq_ignore_ascii_case("DISPLAY") || device.eq_ignore_ascii_case(r"\\.\DISPLAY1"))
        && candidates
            .iter()
            .any(|(name, _)| is_builtin_srgb_name(name))
}

pub(in crate::misc) fn update_legacy(name: &str, command: u32) -> BOOL {
    if command == 1 {
        let Some((data, host)) = load_profile_bytes_from_path(name) else {
            set_last_error(ERROR_FILE_NOT_FOUND);
            return FALSE;
        };
        if !is_valid_icc_profile(&data) {
            set_last_error(ERROR_INVALID_PROFILE);
            return FALSE;
        }
        // A new on-disk profile outside the color directory needs installing.
        // A built-in or an existing color directory file needs only a registry entry.
        let dest = resolve_profile_win_path(basename_str(name));
        if host.is_some() && host != vfs::to_host(&dest) {
            let wide = strings::to_wide_z(name);
            return unsafe { InstallColorProfileW(std::ptr::null(), wide.as_ptr()) };
        }
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .catalog
            .register(name);
        return TRUE;
    }
    let Some((base, _)) = installed(name) else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    match command {
        2 => forget(&base),
        3 => (),
        4 => {
            state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .catalog
                .prefer(base.to_ascii_lowercase());
        }
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    TRUE
}
