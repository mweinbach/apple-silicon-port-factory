//! Private NT operations on Advapi32's guest-only registry. The caller
//! snapshots guest inputs before entering these routines. State changes
//! and watcher selection share the hive lock. Signal only after unlocking.
//!
//! Wine 12.0-rc2 server/registry.c, Copyright 1999 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    join_reg_path, parent_reg_path, predefined_name, registry, resolve_key_with_access,
    signal_reg_events, RegValue, RegWatcher, Registry, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND,
    ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_KEY_DELETED, REG_CREATED_NEW_KEY,
    REG_NOTIFY_CHANGE_ATTRIBUTES, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
    REG_OPENED_EXISTING_KEY,
};
use crate::handles::{self, Event};
use crate::types::{err, HANDLE};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const KEY_CREATE_SUB_KEY: u32 = 4;
const KEY_SET_VALUE: u32 = 2;
const KEY_NOTIFY: u32 = 16;

fn typed_path(handle: HANDLE, access: u32) -> Result<String, u32> {
    if predefined_name(handle).is_some() {
        return Err(ERROR_INVALID_HANDLE);
    }
    resolve_key_with_access(handle, access)
}

pub(crate) fn registry_native_access(handle: HANDLE, access: u32) -> Result<(), u32> {
    let reg = registry().lock().unwrap();
    let path = typed_path(handle, access)?;
    if !reg.keys.contains_key(&path) {
        return Err(ERROR_KEY_DELETED);
    }
    Ok(())
}

// Unlike RegCreateKeyExW, native creation never synthesizes an absent
// intermediate key. Some((class, volatile)) permits creation of the final component,
// None opens an existing key for an RTL value operation.
pub(crate) fn registry_native_key(
    root: HANDLE,
    sub: &str,
    access: u32,
    inherit: bool,
    create: Option<(&str, bool)>,
) -> Result<(HANDLE, u32), u32> {
    if access & !0x300 == 0 || access & 0x300 == 0x300 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if access & 0x200 != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    // Generic bits, MAXIMUM_ALLOWED, KEY_ALL_ACCESS and the native x64 view.
    if access & !0xf20f_013f != 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    if sub.contains(['/', '\0'])
        || (!sub.is_empty()
            && sub
                .split('\\')
                .any(|s| s.is_empty() || s.encode_utf16().count() > 255))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut reg = registry().lock().unwrap();
    // Only NTDLL's absolute-name resolver supplies predefined hive IDs.
    // Relative input handles have already been checked to be real keys.
    let base = match predefined_name(root) {
        Some(name @ ("HKCU" | "HKLM" | "HKU")) => name.to_ascii_lowercase(),
        Some(_) => return Err(ERROR_INVALID_HANDLE),
        // Reopening a root must not amplify the handle's granted rights.
        None if sub.is_empty() => {
            let mut required = access & 0x000f_003f;
            if access & 0x1200_0000 != 0 {
                required |= 0x000f_003f;
            }
            if access & 0xa000_0000 != 0 {
                required |= 0x0002_0019;
            }
            if access & 0x4000_0000 != 0 {
                required |= 0x0002_0006;
            }
            typed_path(root, required)?
        }
        None => typed_path(root, KEY_CREATE_SUB_KEY)?,
    };
    if !reg.keys.contains_key(&base) {
        return Err(ERROR_KEY_DELETED);
    }
    let target = join_reg_path(&base, sub);
    let (disposition, fired) = if reg.keys.contains_key(&target) {
        (REG_OPENED_EXISTING_KEY, Vec::new())
    } else {
        let parent = parent_reg_path(&target).ok_or(ERROR_ACCESS_DENIED)?;
        if !reg.keys.contains_key(parent) {
            return Err(err::ERROR_PATH_NOT_FOUND);
        }
        let (class, volatile) = create.ok_or(ERROR_FILE_NOT_FOUND)?;
        if !volatile && reg.metadata.get(parent).is_some_and(|meta| meta.volatile) {
            return Err(super::ERROR_CHILD_MUST_BE_VOLATILE);
        }
        let leaf = sub.rsplit('\\').next().ok_or(ERROR_INVALID_PARAMETER)?;
        reg.keys.insert(target.clone(), Default::default());
        reg.key_names.insert(target.clone(), leaf.to_owned());
        reg.record_write(parent);
        reg.record_write(&target);
        let meta = reg.metadata.entry(target.clone()).or_default();
        meta.class = class.to_owned();
        meta.volatile = volatile;
        let fired = reg.take_triggered(&[parent], REG_NOTIFY_CHANGE_NAME);
        (REG_CREATED_NEW_KEY, fired)
    };
    let key = reg.open_key(&target, access);
    drop(reg);
    let flags = if inherit {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let handle = handles::insert_with_flags(key, flags);
    signal_reg_events(fired);
    Ok((handle, disposition))
}

pub(crate) fn registry_native_set_time(handle: HANDLE, ticks: u64) -> Result<(), u32> {
    let mut reg = registry().lock().unwrap();
    let path = typed_path(handle, KEY_SET_VALUE)?;
    if !reg.keys.contains_key(&path) {
        return Err(ERROR_KEY_DELETED);
    }
    reg.metadata.entry(path.clone()).or_default().modified = ticks;
    let fired = reg.take_triggered(&[&path], REG_NOTIFY_CHANGE_ATTRIBUTES);
    drop(reg);
    signal_reg_events(fired);
    Ok(())
}

pub(crate) fn registry_native_watch(
    handle: HANDLE,
    other: Option<(HANDLE, bool)>,
    subtree: bool,
    filter: u32,
    event: Arc<Event>,
    blocking: bool,
) -> Result<(), u32> {
    let mut reg = registry().lock().unwrap();
    let path = typed_path(handle, KEY_NOTIFY)?;
    if !reg.keys.contains_key(&path) {
        return Err(ERROR_KEY_DELETED);
    }
    let (secondary, secondary_handle) = match other {
        Some((key, direct)) => {
            let other = typed_path(key, KEY_NOTIFY)?;
            if !reg.keys.contains_key(&other) {
                return Err(ERROR_KEY_DELETED);
            }
            if path.split('\\').next() == other.split('\\').next() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            (Some(other), direct.then_some(key as usize))
        }
        None => (None, None),
    };
    let primary = handles::get_as::<super::RegKey>(handle).ok_or(ERROR_INVALID_HANDLE)?;
    reg.watchers
        .try_reserve(1)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    // Wine server/registry.c retains the original filter until key close,
    // including when the event list empties and gets rearmed.
    let &(watch_subtree, filter) = primary.native_filter.get_or_init(|| (subtree, filter));
    if blocking && filter == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    event.reset();
    reg.watchers.push(RegWatcher {
        secondary,
        secondary_handle,
        key_handle: handle as usize,
        path,
        watch_subtree,
        filter,
        event,
    });
    Ok(())
}

const DELETE: u32 = 0x0001_0000;
const INVALID_HANDLE_VALUE: HANDLE = usize::MAX as HANDLE;

pub(crate) enum RxactCommitAction {
    DeleteKey {
        key_name: String,
        key_handle: HANDLE,
    },
    SetValue {
        key_name: String,
        key_handle: HANDLE,
        value_name: String,
        value_type: u32,
        value_data: Vec<u8>,
    },
}

pub(crate) enum RxactCommitError {
    Win32(HANDLE, u32),
    CannotDelete,
}

#[derive(Default)]
struct StagedRxactOverlay {
    keys: BTreeMap<String, Option<BTreeMap<String, RegValue>>>,
    key_names: BTreeMap<String, Option<String>>,
    volatile: BTreeMap<String, Option<bool>>,
    deleted: BTreeSet<String>,
    modified: BTreeSet<String>,
    name_notify: BTreeSet<String>,
    value_notify: BTreeSet<String>,
}

impl StagedRxactOverlay {
    fn key_exists(&self, reg: &Registry, path: &str) -> bool {
        match self.keys.get(path) {
            Some(opt) => opt.is_some(),
            None => reg.keys.contains_key(path),
        }
    }

    fn is_volatile(&self, reg: &Registry, path: &str) -> bool {
        match self.volatile.get(path) {
            Some(Some(v)) => *v,
            Some(None) => false,
            None => reg.metadata.get(path).is_some_and(|meta| meta.volatile),
        }
    }

    fn has_any_subkey(&self, reg: &Registry, path: &str) -> bool {
        let prefix = format!("{path}\\");
        if reg
            .keys
            .keys()
            .any(|k| k.starts_with(&prefix) && !matches!(self.keys.get(k), Some(None)))
        {
            return true;
        }
        self.keys
            .iter()
            .any(|(k, v)| v.is_some() && k.starts_with(&prefix))
    }

    fn mutable_values<'a>(
        &'a mut self,
        reg: &Registry,
        path: &str,
    ) -> Option<&'a mut BTreeMap<String, RegValue>> {
        if !self.keys.contains_key(path) {
            let existing = reg.keys.get(path)?.clone();
            self.keys.insert(path.to_owned(), Some(existing));
        }
        self.keys.get_mut(path)?.as_mut()
    }

    fn stage_delete(&mut self, target: &str) {
        self.keys.insert(target.to_owned(), None);
        self.key_names.insert(target.to_owned(), None);
        self.volatile.insert(target.to_owned(), None);
        self.deleted.insert(target.to_owned());
        self.name_notify.insert(target.to_owned());
        if let Some(parent) = parent_reg_path(target) {
            self.name_notify.insert(parent.to_owned());
            self.modified.insert(parent.to_owned());
        }
    }
}

fn checked_rxact_subkey(sub: &str) -> Result<&str, u32> {
    if sub.starts_with('\\') || sub.contains(['/', '\0']) || sub.contains(r"\\") {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let sub = sub.strip_suffix('\\').unwrap_or(sub);
    if !sub.is_empty()
        && sub
            .split('\\')
            .any(|s| s.is_empty() || s.encode_utf16().count() > 255)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(sub)
}

/// Atomically stage and commit an RXact action batch under the guest registry
/// lock. Any validation, access, missing-parent, volatile-parent or non-empty
/// delete failure leaves the live guest registry untouched.
pub(crate) fn registry_native_rxact_commit(
    root: HANDLE,
    can_use_handles: bool,
    actions: &[RxactCommitAction],
) -> Result<(), RxactCommitError> {
    let mut reg = registry().lock().unwrap();
    let root_path = typed_path(root, 0).map_err(|e| RxactCommitError::Win32(root, e))?;
    if !reg.keys.contains_key(&root_path) {
        return Err(RxactCommitError::Win32(root, ERROR_KEY_DELETED));
    }

    let mut overlay = StagedRxactOverlay::default();

    for action in actions {
        match action {
            RxactCommitAction::DeleteKey {
                key_name,
                key_handle,
            } => {
                if can_use_handles && *key_handle != INVALID_HANDLE_VALUE {
                    let target = typed_path(*key_handle, DELETE)
                        .map_err(|e| RxactCommitError::Win32(*key_handle, e))?;
                    if !overlay.key_exists(&reg, &target) {
                        return Err(RxactCommitError::Win32(*key_handle, ERROR_KEY_DELETED));
                    }
                    if parent_reg_path(&target).is_none() || overlay.has_any_subkey(&reg, &target) {
                        return Err(RxactCommitError::CannotDelete);
                    }
                    overlay.stage_delete(&target);
                } else {
                    let sub = checked_rxact_subkey(key_name)
                        .map_err(|e| RxactCommitError::Win32(root, e))?;
                    let target = join_reg_path(&root_path, sub);
                    // RXact delete-by-name is idempotent when the target key is already absent.
                    if !overlay.key_exists(&reg, &target) {
                        continue;
                    }
                    if parent_reg_path(&target).is_none() || overlay.has_any_subkey(&reg, &target) {
                        return Err(RxactCommitError::CannotDelete);
                    }
                    overlay.stage_delete(&target);
                }
            }
            RxactCommitAction::SetValue {
                key_name,
                key_handle,
                value_name,
                value_type,
                value_data,
            } => {
                let target = if can_use_handles && *key_handle != INVALID_HANDLE_VALUE {
                    let target = typed_path(*key_handle, KEY_SET_VALUE)
                        .map_err(|e| RxactCommitError::Win32(*key_handle, e))?;
                    if !overlay.key_exists(&reg, &target) {
                        return Err(RxactCommitError::Win32(*key_handle, ERROR_KEY_DELETED));
                    }
                    target
                } else {
                    let sub = checked_rxact_subkey(key_name)
                        .map_err(|e| RxactCommitError::Win32(root, e))?;
                    let target = join_reg_path(&root_path, sub);
                    if !overlay.key_exists(&reg, &target) {
                        typed_path(root, KEY_CREATE_SUB_KEY)
                            .map_err(|e| RxactCommitError::Win32(root, e))?;
                        let parent = parent_reg_path(&target)
                            .ok_or(RxactCommitError::Win32(root, ERROR_ACCESS_DENIED))?;
                        if !overlay.key_exists(&reg, parent) {
                            return Err(RxactCommitError::Win32(root, err::ERROR_PATH_NOT_FOUND));
                        }
                        if overlay.is_volatile(&reg, parent) {
                            return Err(RxactCommitError::Win32(
                                root,
                                super::ERROR_CHILD_MUST_BE_VOLATILE,
                            ));
                        }
                        let leaf = sub
                            .rsplit('\\')
                            .next()
                            .ok_or(RxactCommitError::Win32(root, ERROR_INVALID_PARAMETER))?;
                        overlay.keys.insert(target.clone(), Some(BTreeMap::new()));
                        overlay.key_names.insert(target.clone(), Some(leaf.to_owned()));
                        overlay.volatile.insert(target.clone(), Some(false));
                        overlay.modified.insert(parent.to_owned());
                        overlay.modified.insert(target.clone());
                        overlay.name_notify.insert(parent.to_owned());
                    } else if sub.is_empty() {
                        typed_path(root, KEY_SET_VALUE)
                            .map_err(|e| RxactCommitError::Win32(root, e))?;
                    }
                    target
                };

                let values = overlay
                    .mutable_values(&reg, &target)
                    .ok_or(RxactCommitError::Win32(root, ERROR_KEY_DELETED))?;
                values.insert(
                    value_name.to_ascii_lowercase(),
                    RegValue {
                        name: value_name.clone(),
                        ty: *value_type,
                        data: value_data.clone(),
                    },
                );
                overlay.modified.insert(target.clone());
                overlay.value_notify.insert(target);
            }
        }
    }

    for path in &overlay.deleted {
        reg.retire_key(path);
    }
    for (path, entry) in overlay.keys {
        match entry {
            Some(values) => {
                reg.keys.insert(path, values);
            }
            None => {
                reg.keys.remove(&path);
                reg.key_names.remove(&path);
                reg.metadata.remove(&path);
            }
        }
    }
    for (path, leaf) in overlay.key_names {
        match leaf {
            Some(name) => {
                reg.key_names.insert(path, name);
            }
            None => {
                reg.key_names.remove(&path);
            }
        }
    }
    for (path, vol) in overlay.volatile {
        match vol {
            Some(v) => {
                reg.metadata.entry(path).or_default().volatile = v;
            }
            None => {
                reg.metadata.remove(&path);
            }
        }
    }
    for path in &overlay.modified {
        if reg.keys.contains_key(path) {
            reg.record_write(path);
        }
    }

    let name_refs: Vec<&str> = overlay.name_notify.iter().map(String::as_str).collect();
    let mut fired = if name_refs.is_empty() {
        Vec::new()
    } else {
        reg.take_triggered(&name_refs, REG_NOTIFY_CHANGE_NAME)
    };
    let val_refs: Vec<&str> = overlay.value_notify.iter().map(String::as_str).collect();
    if !val_refs.is_empty() {
        fired.extend(reg.take_triggered(&val_refs, REG_NOTIFY_CHANGE_LAST_SET));
    }
    if !overlay.deleted.is_empty() {
        reg.take_retired_watches(&mut fired);
    }
    drop(reg);
    signal_reg_events(fired);
    Ok(())
}
