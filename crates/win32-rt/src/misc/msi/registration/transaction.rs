// SPDX-License-Identifier: LGPL-2.1-or-later
//! Guest-only multiple-package transaction ownership. The SDK's
//! MsiBeginTransaction / MsiJoinTransaction / MsiEndTransaction contracts
//! require a waitable event and a real MSI handle. A transaction is owned by
//! a process, not by its creating thread. Every thread in this runtime shares
//! the same guest process and registry. No system Installer service is used.

use super::*;
use crate::handles::{self, Event};

mod journal;
pub(super) use self::journal::Journal;

const CHAIN_EMBEDDED_UI: u32 = 1;
const JOIN_EXISTING_UI: u32 = 2;
const ERROR_INSTALL_ALREADY_RUNNING: u32 = 1618;
const ERROR_ROLLBACK_DISABLED: u32 = 1653;

/// A package can take time to read and validate. Remember the guest Installer
/// state it was prepared against without holding a lock across file reads or
/// guest callbacks. A completed rollback must also invalidate pending work.
#[derive(Clone, Default)]
pub(in crate::misc::msi) struct Registration {
    revision: u64,
    pub(super) patches: servicing::Store,
    pub(super) transforms: transforms::Store,
}

// Registration may invoke user callbacks while reading a package. Do not
// hold the installer mutex over a callback. An active operation blocks
// transaction completion, changes of owner and nested installations.
pub(super) struct Installation(());

pub(super) fn enter() -> Result<Installation, u32> {
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    install137::allow_install()?;
    if state.running_installation {
        return Err(ERROR_INSTALL_ALREADY_RUNNING);
    }
    state.running_installation = true;
    Ok(Installation(()))
}

impl Drop for Installation {
    fn drop(&mut self) {
        let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        state.running_installation = false;
    }
}

pub(super) fn snapshot() -> Registration {
    msi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .registration
        .clone()
}

impl Registration {
    pub(in crate::misc::msi) fn purge_user_sid(&mut self, sid: &str) {
        Arc::make_mut(&mut self.patches).retain(|(_, owner, _), _| owner != sid);
        Arc::make_mut(&mut self.transforms).retain(|(_, owner, _), _| owner != sid);
        self.advance();
    }

    fn advance(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub(super) fn publish(
        &self,
        apply: impl FnOnce(&mut Journal) -> Result<(), u32>,
    ) -> Result<(), u32> {
        self.publish_with_patches(self.patches.clone(), apply)
    }

    pub(super) fn publish_with_patches(
        &self,
        next: servicing::Store,
        apply: impl FnOnce(&mut Journal) -> Result<(), u32>,
    ) -> Result<(), u32> {
        self.publish_updates(next, self.transforms.clone(), apply)
    }

    pub(super) fn publish_updates(
        &self,
        patches: servicing::Store,
        transforms: transforms::Store,
        apply: impl FnOnce(&mut Journal) -> Result<(), u32>,
    ) -> Result<(), u32> {
        let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        install137::allow_install()?;
        if self.revision != state.registration.revision {
            return Err(ERROR_INSTALL_ALREADY_RUNNING);
        }
        publish_locked(&mut state, apply)?;
        state.registration.patches = patches;
        state.registration.transforms = transforms;
        Ok(())
    }
}

pub(in crate::misc::msi) struct Transaction {
    owner_change: Arc<Event>,
    ui_level: INSTALLUILEVEL,
    journal: Journal,
    prior_patches: servicing::Store,
    prior_transforms: transforms::Store,
}

fn active(state: &mut MsiGlobalState) -> Option<&mut Transaction> {
    state.handles.values_mut().find_map(|obj| match obj {
        MsiObject::Transaction(Some(tx)) => Some(tx.as_mut()),
        _ => None,
    })
}

pub(super) fn disabled(policy: &str) -> Result<bool, u32> {
    for hive in [HKLM, HKCU] {
        if let Some(key) = Key::open(hive, r"Software\Policies\Microsoft\Windows\Installer") {
            if product::dword(&key, policy)? == Some(1) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

unsafe fn begin<T: Text>(
    name: *const T,
    attrs: u32,
    id: *mut MSIHANDLE,
    event: *mut HANDLE,
) -> Result<(), u32> {
    if !input::writable(id)
        || !input::writable(event)
        || attrs & !CHAIN_EMBEDDED_UI != 0
        || input::text(name)?.is_empty()
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    install137::allow_install()?;
    if state.running_installation || active(&mut state).is_some() {
        return Err(ERROR_INSTALL_ALREADY_RUNNING);
    }
    if disabled("DisableRollback")? {
        return Err(ERROR_ROLLBACK_DISABLED);
    }
    let owner_change = Arc::new(Event::new(true, false, None));
    let caller_event = handles::insert(owner_change.clone());
    let transaction = Transaction {
        owner_change,
        ui_level: state.ui_level,
        journal: Journal::default(),
        prior_patches: state.registration.patches.clone(),
        prior_transforms: state.registration.transforms.clone(),
    };
    let handle = state.alloc(MsiObject::Transaction(Some(Box::new(transaction))));
    state.registration.advance();
    id.write_unaligned(handle);
    event.write_unaligned(caller_event);
    Ok(())
}

pub unsafe extern "win64" fn MsiBeginTransactionW(
    name: LPCWSTR,
    attrs: u32,
    id: *mut MSIHANDLE,
    event: *mut HANDLE,
) -> u32 {
    begin(name, attrs, id, event).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiBeginTransactionA(
    name: LPCSTR,
    attrs: u32,
    id: *mut MSIHANDLE,
    event: *mut HANDLE,
) -> u32 {
    begin(name, attrs, id, event).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiJoinTransaction(
    handle: MSIHANDLE,
    attrs: u32,
    event: *mut HANDLE,
) -> u32 {
    if !input::writable(event) || attrs & !(CHAIN_EMBEDDED_UI | JOIN_EXISTING_UI) != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Transaction(Some(tx))) = state.handles.get(&handle) else {
        return ERROR_INVALID_HANDLE_STATE;
    };
    if state.running_installation {
        return ERROR_INSTALL_ALREADY_RUNNING;
    }
    // A rejoin within this process does not change the owning process.
    // Give the caller an independent handle to the same unsignaled event.
    let next = handles::insert(tx.owner_change.clone());
    state.ui_level = tx.ui_level;
    event.write_unaligned(next);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEndTransaction(decision: u32) -> u32 {
    if decision > 1 {
        return ERROR_INVALID_PARAMETER;
    }
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    if state.running_installation && active(&mut state).is_some() {
        return ERROR_INSTALL_ALREADY_RUNNING;
    }
    // The completed ID remains closable but cannot be joined again.
    let Some(mut tx) = state.handles.values_mut().find_map(|obj| match obj {
        MsiObject::Transaction(slot) => slot.take(),
        _ => None,
    }) else {
        return ERROR_ACCESS_DENIED;
    };
    state.registration.advance();
    if decision == 0 {
        state.registration.patches = tx.prior_patches;
        state.registration.transforms = tx.prior_transforms;
        return tx.journal.rollback().err().unwrap_or(ERROR_SUCCESS);
    }
    ERROR_SUCCESS
}

// Called under the handle-table lock. Closing the last transaction ID
// before MsiEndTransaction abandons, rather than commits, the package work.
pub(in crate::misc::msi) fn abandon(obj: &mut MsiObject, registration: &mut Registration) {
    if let MsiObject::Transaction(tx) = obj {
        if let Some(mut unfinished) = tx.take() {
            registration.advance();
            registration.patches = unfinished.prior_patches;
            registration.transforms = unfinished.prior_transforms;
            if unfinished.journal.rollback().is_err() {
                log::warn!("msi: a guest value changed during transaction rollback");
            }
        }
    }
}

/// Publish a small, self-contained set of virtual registry changes. There
/// must be no callbacks, package parsing, file I/O or MSI calls in this closure.
/// A failed operation rolls back its own changes even outside a transaction.
fn publish_locked(
    state: &mut MsiGlobalState,
    apply: impl FnOnce(&mut Journal) -> Result<(), u32>,
) -> Result<(), u32> {
    let mut changes = Journal::default();
    if let Err(error) = apply(&mut changes) {
        changes.rollback()?;
        return Err(error);
    }
    state.registration.advance();
    if let Some(tx) = active(state) {
        tx.journal.append(changes);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
