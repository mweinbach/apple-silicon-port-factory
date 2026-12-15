//! Atomic registration of exclusive COM class trees under the active HKCR.
//! No guest calls or guest-memory accesses while holding the registry lock.

use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(PartialEq, Eq)]
pub(crate) struct Owner {
    pub file: (u64, u64),
    pub digest: [u8; 32],
    pub mvid: [u8; 16],
}

pub(crate) struct Key<'a> {
    pub path: String,
    pub values: Vec<(&'static str, &'a str)>,
}

fn sz(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// All owned keys must either be absent, or still be the same registration
/// with exactly the expected values and children. Refuse foreign versions,
/// even when the default InprocServer32 still names the same server.
pub(crate) fn apply(
    owner: Owner,
    keys: Vec<Key<'_>>,
    category: Key<'_>,
    remove: bool,
) -> Result<(), u32> {
    const COLLISION: u32 = crate::types::err::ERROR_ALREADY_EXISTS;
    let mut reg = registry().lock().unwrap();
    let root = resolve_key_with_access(HKEY_CLASSES_ROOT as HANDLE, 0x0f)?;
    if !reg.keys.contains_key(&root) {
        return Err(ERROR_KEY_DELETED);
    }
    let mut owned = BTreeSet::new();
    let mut writes = BTreeMap::new();
    let mut create = BTreeMap::new();
    let mut existing = 0;
    for (key, shared) in keys
        .into_iter()
        .map(|k| (k, false))
        .chain([(category, true)])
    {
        if shared && remove {
            continue;
        }
        let mut path = root.clone();
        for segment in key.path.split('\\') {
            if segment.is_empty() || segment.contains(['/', '\0']) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let next = join_reg_path(&path, segment);
            if !reg.keys.contains_key(&next) && !remove {
                if let Some(sd) = reg.metadata.get(&path).and_then(|m| m.security.as_ref()) {
                    user_object_check(&sd.selected(7), 4, [0x20019, 0x20006, 0x20019, 0xf003f])?;
                }
                create.insert(next.clone(), segment.to_owned());
            }
            path = next;
        }
        if !shared && !owned.insert(path.clone()) {
            return Err(COLLISION);
        }
        let live = reg.keys.get(&path);
        if let Some(values) = live {
            let meta = reg.metadata.get(&path);
            if !shared {
                if meta.and_then(|m| m.registration.as_deref()) != Some(&owner)
                    || values.len() != key.values.len()
                {
                    return Err(COLLISION);
                }
                existing += 1;
            }
            if let Some(sd) = meta.and_then(|m| m.security.as_ref()) {
                let access = if remove { 0x10003 } else { 3 };
                user_object_check(
                    &sd.selected(7),
                    access,
                    [0x20019, 0x20006, 0x20019, 0xf003f],
                )?;
            }
        }
        for (name, text) in key.values {
            let data = sz(text);
            let index = name.to_ascii_lowercase();
            match live.and_then(|v| v.get(&index)) {
                Some(v) if v.ty == REG_SZ && v.data == data => (),
                Some(_) => return Err(COLLISION),
                None if live.is_some() && !shared => return Err(COLLISION),
                None if !remove => {
                    writes.insert(
                        (path.clone(), index),
                        RegValue {
                            name: name.into(),
                            ty: REG_SZ,
                            data,
                        },
                    );
                }
                None => (),
            }
        }
    }
    if existing != 0 && existing != owned.len() {
        return Err(COLLISION);
    }
    if existing != 0 {
        for path in &owned {
            let prefix = format!("{path}\\");
            for (child, _) in reg
                .keys
                .range(prefix.clone()..)
                .take_while(|(k, _)| k.starts_with(&prefix))
            {
                if !owned.contains(child) {
                    return Err(COLLISION);
                }
            }
        }
    }

    // Nothing below this line can fail. Publish parents first on insertion,
    // children first on removal. Shared roots and categories are never owned.
    let mut parents = BTreeSet::new();
    let mut changed = BTreeSet::new();
    if remove && existing != 0 {
        for path in owned.iter().rev() {
            reg.retire_key(path);
            reg.keys.remove(path);
            reg.metadata.remove(path);
            reg.key_names.remove(path);
            parents.insert(parent_reg_path(path).unwrap().to_owned());
        }
    } else if !remove {
        let owner = Arc::new(owner);
        for (path, name) in create {
            let parent = parent_reg_path(&path).unwrap();
            let volatile = reg.metadata.get(parent).is_some_and(|m| m.volatile);
            parents.insert(parent.to_owned());
            reg.keys.entry(path.clone()).or_default();
            reg.key_names.insert(path.clone(), name);
            reg.record_write(&path);
            let meta = reg.metadata.entry(path.clone()).or_default();
            meta.volatile = volatile;
            if owned.contains(&path) {
                meta.registration = Some(owner.clone());
            }
        }
        for ((path, index), value) in writes {
            reg.keys.get_mut(&path).unwrap().insert(index, value);
            changed.insert(path);
        }
    }
    for path in parents.union(&changed) {
        if reg.keys.contains_key(path) {
            reg.record_write(path);
        }
    }
    let mut events = Vec::new();
    for (paths, mask) in [
        (&parents, REG_NOTIFY_CHANGE_NAME),
        (&changed, REG_NOTIFY_CHANGE_LAST_SET),
    ] {
        if !paths.is_empty() {
            let refs: Vec<_> = paths.iter().map(String::as_str).collect();
            events.extend(reg.take_triggered(&refs, mask));
        }
    }
    reg.take_retired_watches(&mut events);
    drop(reg);
    signal_reg_events(events);
    Ok(())
}
