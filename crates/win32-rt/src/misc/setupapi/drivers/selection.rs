//! Microsoft Learn: SetupDiSelectDevice (setupapi.h), DIF_SELECTDEVICE and
//! SP_DEVINSTALL_PARAMS. Offer prebuilt local candidates one at a time. Selecting
//! a model changes only the selected driver, never the device's installation.

use super::*;
use crate::kernel32::guest;
use std::cell::Cell;

const DI_SHOWOEM: u32 = 1;
const DI_SHOWCOMPAT: u32 = 2;
const DI_SHOWCLASS: u32 = 4;
const DI_QUIETINSTALL: u32 = 0x0080_0000;
const DI_USECI_SELECTSTRINGS: u32 = 0x0800_0000;
const ERROR_DI_BAD_PATH: u32 = 0xe000_0214;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;
pub(super) const MAX_CHOICES: usize = 128;

thread_local! {
    pub(super) static SELECTING: Cell<bool> = const { Cell::new(false) };
}

#[derive(PartialEq)]
struct Selection {
    record: Option<[u8; 32]>,
    class: [u8; 16],
    parent: usize,
    flags: u32,
    previous: Option<(u32, usize)>,
    choices: Vec<(u32, usize)>,
}

impl Selection {
    unsafe fn snapshot(
        state: &InstallParams,
        class: Option<[u8; 16]>,
        data: *mut u8,
    ) -> Result<Self, u32> {
        let class = class
            .filter(|g| *g != [0; 16])
            .ok_or(ERROR_NO_ASSOCIATED_CLASS)?;
        let record = if data.is_null() {
            None
        } else {
            if !guest::writable(data, 32) {
                return Err(ERROR_INVALID_USER_BUFFER);
            }
            Some(guest::read::<32>(data).map_err(|_| ERROR_INVALID_USER_BUFFER)?)
        };
        let flags = state.flags;
        if flags & DI_QUIETINSTALL != 0 || SetupGetNonInteractiveMode() != FALSE {
            return Err(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        }
        if flags & (DI_SHOWOEM | DI_USECI_SELECTSTRINGS) != 0 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let show = flags & (DI_SHOWCOMPAT | DI_SHOWCLASS);
        let mut choices = Vec::new();
        for (kind, bit) in [(COMPAT, DI_SHOWCOMPAT), (CLASS, DI_SHOWCLASS)] {
            if (kind == COMPAT && record.is_none()) || (show != 0 && show & bit == 0) {
                continue;
            }
            for driver in state.drivers.list(kind)? {
                if driver.flags & (DNF_BAD_DRIVER | DNF_EXCLUDEFROMLIST) == 0 {
                    if choices.len() == MAX_CHOICES {
                        return Err(ERROR_NOT_SUPPORTED);
                    }
                    choices.push((kind, driver.cookie));
                }
            }
            if show == 0 && !choices.is_empty() {
                break;
            }
        }
        if choices.is_empty() {
            return Err(if !state.driver_path.is_empty() {
                ERROR_DI_BAD_PATH
            } else if show == DI_SHOWCOMPAT {
                ERROR_NO_COMPAT_DRIVERS
            } else {
                ERROR_NO_CLASS_DRIVER_LIST
            });
        }
        Ok(Self {
            record,
            class,
            parent: state.parent,
            flags,
            previous: state.drivers.selected,
            choices,
        })
    }
}

pub(super) fn choice_text(model: &Model, index: usize, total: usize) -> Result<String, u32> {
    let fields = [
        &model.description,
        &model.manufacturer,
        &model.source.provider,
        &model.source.path,
    ];
    if fields.iter().any(|s| s.encode_utf16().count() > 260 || s.chars().any(char::is_control)) {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(format!(
        "Select this driver? ({} of {})\n{}\nManufacturer: {}\nProvider: {}\nINF: {}",
        index + 1, total, model.description, model.manufacturer, model.source.provider, model.source.path
    ))
}

pub(super) unsafe fn select(
    set: HANDLE,
    data: *mut u8,
    mut ask: impl FnMut(usize, &str) -> Result<bool, u32>,
) -> Result<(), u32> {
    // No HDEVINFO lock or guest references may survive a modal callback.
    let (selection, models) = with_driver_scope(set, data, |state, class, _| {
        let selection = Selection::snapshot(state, class, data)?;
        let mut models = Vec::with_capacity(selection.choices.len());
        for &(kind, cookie) in &selection.choices {
            models.push(Arc::clone(&state.drivers.lookup(kind, cookie)?.model));
        }
        Ok((selection, models))
    })?;
    for (i, model) in models.iter().enumerate() {
        let body = choice_text(model, i, models.len())?;
        let accepted = ask(selection.parent, &body)?;
        with_driver_scope(set, data, |state, class, _| {
            // The hook could have rebuilt the list, removed the device, changed
            // the selection, or reused the caller's buffer for another device.
            if Selection::snapshot(state, class, data)? != selection {
                return Err(ERROR_INVALID_PARAMETER);
            }
            if accepted {
                if selection.record.is_some() {
                    guest::write(data.add(4), &selection.class)?;
                }
                state.drivers.selected = Some(selection.choices[i]);
            }
            Ok(())
        })?;
        if accepted {
            return Ok(());
        }
    }
    Err(ERROR_CANCELLED)
}

pub(super) unsafe fn ask_driver(parent: usize, body: &str) -> Result<bool, u32> {
        // MB_YESNOCANCEL | MB_DEFBUTTON3. Never auto-accept in headless mode.
        match crate::misc::windows_storage::present_modal_dialog(
            parent as _,
            "Select a driver",
            body,
            0x203,
        ) {
            6 => Ok(true),
            7 => Ok(false),
            0 if crate::teb::last_error() != 0 => Err(crate::teb::last_error()),
            _ => Err(ERROR_CANCELLED),
        }
}

pub unsafe extern "win64" fn SetupDiSelectDevice(set: HANDLE, data: *mut u8) -> BOOL {
    if SELECTING.replace(true) {
        return finish(Err(170)); // ERROR_BUSY: recursive modal selection
    }
    let result = select(set, data, |parent, body| ask_driver(parent, body));
    SELECTING.set(false);
    finish(result)
}
