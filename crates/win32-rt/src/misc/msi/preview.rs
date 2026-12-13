// SPDX-License-Identifier: LGPL-2.1-or-later
// Preview handles and modeless lifetime adapted from Wine 12.0-rc2
// dlls/msi/dialog.c and include/msiquery.h. Copyright 2005 Mike McCormack
// and Aric Stewart for CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! MSI authoring preview. The SDK's MsiQuery.h specifies inactive modeless
//! windows, with a null name removing the dialog or billboard. A preview is
//! owner-thread bound and never interprets installer control events.

mod model;
mod render;

use super::*;
use crate::kernel32::memory;
use model::Model;
use render::Active;

pub(super) struct Session {
    database: Arc<Mutex<MsiDatabase>>,
    active: Option<Active>,
    updating: bool,
}

pub unsafe extern "win64" fn MsiEnableUIPreview(
    database: MSIHANDLE,
    preview: *mut MSIHANDLE,
) -> u32 {
    if preview.is_null() || memory::inaccessible(preview as usize, 4, true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Database(db)) = state.handles.get(&database) else {
        return ERROR_INVALID_HANDLE;
    };
    let session = Session {
        database: db.clone(),
        active: None,
        updating: false,
    };
    preview.write_unaligned(state.alloc(MsiObject::Preview(session)));
    ERROR_SUCCESS
}

fn model(db: Arc<Mutex<MsiDatabase>>, name: &str, board: bool) -> Option<Model> {
    let (mut model, mut properties) = {
        let source = db.lock().unwrap_or_else(|e| e.into_inner());
        let model = if board {
            Model::billboard(&source, name)?
        } else {
            Model::read(&source, name)?
        };
        (model, initial_properties(&source))
    };
    // Never open a live install session or call UI/feature services with
    // a database guard held. Formatting gets a private property snapshot.
    feature::standard_folders(&mut properties);
    let session = MsiInstall {
        log: None,
        ui_level: INSTALLUILEVEL_FULL,
        db,
        properties,
        modes: HashMap::new(),
        feature_attrs: HashMap::new(),
        feature_plan: Default::default(),
        messages: Default::default(),
    };
    model.format(&session)?;
    Some(model)
}

unsafe fn update(handle: MSIHANDLE, control: Option<&str>, name: Option<&str>) -> u32 {
    // A window procedure may reenter the installer while a preview is
    // replaced. Keep every USER32 call and destructor outside MSI locks.
    let (database, mut active) = {
        let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        if state.owners.get(&handle) != Some(&std::thread::current().id()) {
            return ERROR_INVALID_HANDLE;
        }
        let Some(MsiObject::Preview(session)) = state.handles.get_mut(&handle) else {
            return ERROR_INVALID_HANDLE;
        };
        if session.updating {
            return ERROR_FUNCTION_FAILED;
        }
        session.updating = true;
        (session.database.clone(), session.active.take())
    };
    let attempt = || -> Option<()> {
        if let Some(control) = control {
            let board = match name {
                Some(name) => Some(model(database, name, true)?),
                None => None,
            };
            active.as_mut()?.billboard(control, board.as_ref())
        } else {
            drop(active.take());
            if let Some(name) = name {
                active = Some(Active::open(&model(database, name, false)?)?);
            }
            Some(())
        }
    };
    let success = attempt().is_some();
    {
        let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(MsiObject::Preview(session)) = state.handles.get_mut(&handle) else {
            // A nested call closed this handle. Dropping the unclaimed
            // window after unlocking releases its controls and GDI font.
            return ERROR_INVALID_HANDLE;
        };
        session.updating = false;
        session.active = active;
    }
    if success {
        ERROR_SUCCESS
    } else {
        let api = if control.is_some() {
            "MsiPreviewBillboard"
        } else {
            "MsiPreviewDialog"
        };
        log::warn!("msi!{api}: missing, unsupported or unrenderable preview");
        ERROR_FUNCTION_FAILED
    }
}

fn name<T>(value: *const T) -> Result<Option<String>, u32> {
    if value.is_null() {
        return Ok(None);
    }
    memory::read_terminated_text(value as usize, std::mem::size_of::<T>() == 2, 73)
        .map(Some)
        .map_err(|_| ERROR_INVALID_PARAMETER)
}

unsafe fn preview<T>(handle: MSIHANDLE, host: Option<*const T>, value: *const T) -> u32 {
    let control = match host.map(name).transpose() {
        Ok(None) => None,
        Ok(Some(Some(s))) if !s.is_empty() => Some(s),
        _ => return ERROR_INVALID_PARAMETER,
    };
    match name(value) {
        Ok(value) => update(handle, control.as_deref(), value.as_deref()),
        Err(error) => error,
    }
}

pub unsafe extern "win64" fn MsiPreviewDialogA(handle: MSIHANDLE, dialog: LPCSTR) -> u32 {
    preview(handle, None, dialog)
}
pub unsafe extern "win64" fn MsiPreviewDialogW(handle: MSIHANDLE, dialog: LPCWSTR) -> u32 {
    preview(handle, None, dialog)
}
pub unsafe extern "win64" fn MsiPreviewBillboardA(
    handle: MSIHANDLE,
    control: LPCSTR,
    billboard: LPCSTR,
) -> u32 {
    preview(handle, Some(control), billboard)
}
pub unsafe extern "win64" fn MsiPreviewBillboardW(
    handle: MSIHANDLE,
    control: LPCWSTR,
    billboard: LPCWSTR,
) -> u32 {
    preview(handle, Some(control), billboard)
}

#[cfg(test)]
mod tests;
