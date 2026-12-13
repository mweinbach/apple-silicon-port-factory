//! Setup class and selected-driver installation for a standard desktop
//! token. DI_NOVCP permits file *queuing* without driver-install rights.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/devinst.c, copyright 2000
//! Andreas Mohr for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later
//! See Microsoft Learn SetupDiInstallDriverFiles and SetupDiInstallClassEx.
use super::*;
use crate::misc::ole32::parse_guid_str;
use inf::actions::{rows, OpenInf};
use std::collections::HashSet;
use std::ptr::null;

const DI_NOVCP: u32 = 0x8;
const DI_NOFILECOPY: u32 = 0x0100_0000;
const DI_FORCECOPY: u32 = 0x0200_0000;
const DI_NOBROWSE: u32 = 0x200;
const DI_QUIETINSTALL: u32 = 0x0080_0000;
const SP_COPY_NEWER_ONLY: u32 = 0x10000;
const NO_SECTION: u32 = 0xe000_0101;
const INVALID_CLASS: u32 = 0xe000_0206;
const NO_FILE_COPY: u32 = 0xe000_020f;

fn queue_handle(flags: u32, queue: HANDLE) -> Result<(), u32> {
    if flags & DI_NOVCP == 0 {
        return Ok(());
    }
    if queue.is_null() || queue == INVALID_HANDLE_VALUE {
        return Err(ERROR_INVALID_PARAMETER);
    }
    queue::check_building(queue)
}

unsafe fn install_class<T: cfgmgr::Unit>(
    name: *const T,
    flags: u32,
    queue: HANDLE,
    interface: *const u8,
    first: *const c_void,
    second: *const c_void,
) -> Result<(), u32> {
    if !first.is_null() || !second.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & !(DI_NOVCP | DI_FORCECOPY | DI_QUIETINSTALL | DI_NOBROWSE) != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    queue_handle(flags, queue)?;
    let class = if interface.is_null() {
        None
    } else {
        if !cfgmgr::accessible(interface as usize, 16, false) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let guid = interface.cast::<[u8; 16]>().read_unaligned();
        if guid == [0; 16] {
            return Err(INVALID_CLASS);
        }
        Some(guid)
    };
    if !name.is_null() {
        let name = T::input(name)
            .filter(|s| !s.is_empty())
            .ok_or(ERROR_INVALID_PARAMETER)?;
        let file = OpenInf::open(&name)?;
        if let Some(guid) = class {
            let section = file.actual("InterfaceInstall32")?;
            let row = rows(file.0, &section)?
                .into_iter()
                .find(|entry| parse_guid_str(&entry.key) == Some(guid))
                .ok_or(NO_SECTION)?;
            rows(file.0, row.get(0))?;
        } else {
            let version = rows(file.0, "Version")?;
            let guid = version
                .iter()
                .find(|row| row.key.eq_ignore_ascii_case("ClassGuid"))
                .and_then(|row| parse_guid_str(row.get(0)))
                .ok_or(INVALID_CLASS)?;
            if guid == [0; 16]
                || !version
                    .iter()
                    .any(|row| row.key.eq_ignore_ascii_case("Class") && !row.get(0).is_empty())
            {
                return Err(INVALID_CLASS);
            }
            rows(file.0, &file.actual("ClassInstall32")?)?;
        }
    } else if class.is_none() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Class setup always writes class registry state, even with DI_NOVCP.
    Err(inf::store::change_denied())
}

fn interfaces(inf: HANDLE, section: &str) -> Result<Vec<String>, u32> {
    let rows = match rows(inf, &format!("{section}.Interfaces")) {
        Err(NO_SECTION) => return Ok(Vec::new()),
        other => other?,
    };
    let mut names = Vec::new();
    for row in rows {
        if row.key.eq_ignore_ascii_case("AddInterface") {
            if parse_guid_str(row.get(0)).is_none()
                || row.get(1).contains(['\\', '/'])
                || row.get(2).is_empty()
            {
                return Err(ERROR_INVALID_DATA);
            }
            names.push(row.get(2).to_owned());
        } else if row.key.eq_ignore_ascii_case("Include") || row.key.eq_ignore_ascii_case("Needs") {
            return Err(ERROR_NOT_SUPPORTED);
        }
    }
    Ok(names)
}

fn file_sections(inf: HANDLE, section: &str) -> Result<Vec<String>, u32> {
    let mut pending = vec![section.to_owned()];
    pending.extend(interfaces(inf, section)?);
    let mut seen = HashSet::new();
    let mut sections = Vec::new();
    let mut bytes = 0;
    let mut cursor = 0;
    while cursor < pending.len() {
        let name = std::mem::take(&mut pending[cursor]);
        cursor += 1;
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        if seen.len() > 256 {
            return Err(crate::types::err::ERROR_NOT_ENOUGH_MEMORY);
        }
        for row in rows(inf, &name)? {
            if row.key.eq_ignore_ascii_case("Include") {
                return Err(ERROR_NOT_SUPPORTED);
            }
            if row.key.eq_ignore_ascii_case("Needs") {
                for field in row.fields {
                    super::super::file_sections::account_bytes(&mut bytes, field.len() + 32)?;
                    pending.push(field);
                }
            }
        }
        sections.push(name);
    }
    Ok(sections)
}

#[derive(Clone, Copy)]
enum Operation {
    Device,
    Files,
    Interfaces,
    CoInstallers,
}

unsafe fn install_driver(set: HANDLE, data: *const u8, operation: Operation) -> Result<(), u32> {
    let (model, flags, queue) = with_driver_scope(set, data, |state, _, entry| {
        if entry.is_none() && !matches!(operation, Operation::Files) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let (kind, cookie) = state.drivers.selected.ok_or(ERROR_NO_DRIVER_SELECTED)?;
        let driver = state.drivers.lookup(kind, cookie)?;
        if driver.flags & DNF_BAD_DRIVER != 0 {
            return Err(ERROR_INVALID_DATA);
        }
        Ok((
            driver.model.clone(),
            state.flags,
            state.file_queue as HANDLE,
        ))
    })?;
    if matches!(operation, Operation::Device | Operation::Files) {
        queue_handle(flags, queue)?;
    }
    let inf = driver_scan::open_selected(&model)?;
    let section = inf.actual(&model.section)?;
    match operation {
        Operation::Files => {
            if flags & DI_NOFILECOPY != 0 {
                return Err(NO_FILE_COPY);
            }
            let names = file_sections(inf.0, &section)?;
            if flags & DI_NOVCP != 0 {
                let style = if flags & DI_FORCECOPY == 0 {
                    SP_COPY_NEWER_ONLY
                } else {
                    0
                };
                return queue::append_driver_files(queue, inf.0, &names, style);
            }
        }
        Operation::Interfaces => {
            for name in interfaces(inf.0, &section)? {
                rows(inf.0, &name)?;
            }
        }
        Operation::CoInstallers => match rows(inf.0, &format!("{section}.CoInstallers")) {
            Err(NO_SECTION) | Ok(_) => {}
            Err(e) => return Err(e),
        },
        Operation::Device => {
            rows(inf.0, &section)?;
        }
    }
    // A device change also requires installing a signed driver, or an
    // administrator to write its per-driver/interface registry keys.
    Err(inf::store::change_denied())
}

pub unsafe extern "win64" fn SetupDiInstallClassA(
    _parent: HWND,
    name: *const u8,
    flags: u32,
    queue: HANDLE,
) -> BOOL {
    finish(install_class(name, flags, queue, null(), null(), null()))
}
pub unsafe extern "win64" fn SetupDiInstallClassExA(
    _parent: HWND,
    name: *const u8,
    flags: u32,
    queue: HANDLE,
    interface: *const u8,
    first: *const c_void,
    second: *const c_void,
) -> BOOL {
    finish(install_class(name, flags, queue, interface, first, second))
}

pub unsafe extern "win64" fn SetupDiInstallClassW(
    _parent: HWND,
    name: *const u16,
    flags: u32,
    queue: HANDLE,
) -> BOOL {
    finish(install_class(name, flags, queue, null(), null(), null()))
}
pub unsafe extern "win64" fn SetupDiInstallClassExW(
    _parent: HWND,
    name: *const u16,
    flags: u32,
    queue: HANDLE,
    interface: *const u8,
    first: *const c_void,
    second: *const c_void,
) -> BOOL {
    finish(install_class(name, flags, queue, interface, first, second))
}

pub unsafe extern "win64" fn SetupDiInstallDevice(set: HANDLE, data: *mut u8) -> BOOL {
    finish(install_driver(set, data, Operation::Device))
}

pub unsafe extern "win64" fn SetupDiInstallDeviceInterfaces(set: HANDLE, data: *mut u8) -> BOOL {
    finish(install_driver(set, data, Operation::Interfaces))
}

pub unsafe extern "win64" fn SetupDiInstallDriverFiles(set: HANDLE, data: *mut u8) -> BOOL {
    finish(install_driver(set, data, Operation::Files))
}

pub unsafe extern "win64" fn SetupDiRegisterCoDeviceInstallers(set: HANDLE, data: *mut u8) -> BOOL {
    finish(install_driver(set, data, Operation::CoInstallers))
}
