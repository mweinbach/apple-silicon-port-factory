//! Parse installation directives before applying any of them. Adapted from
//! Wine 12.0-rc2 dlls/setupapi/install.c, copyright 2002 Alexandre Julliard
//! for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::strings::to_wide_z;
use crate::teb::last_error;
use std::ptr::{null, null_mut};

mod registry;
pub(in super::super) use registry::data as registry_data;
mod section;
pub use section::{
    InstallHinfSection, InstallHinfSectionA, InstallHinfSectionW, SetupInstallFromInfSectionA,
    SetupInstallFromInfSectionW,
};

mod services;
pub use services::{
    SetupInstallServicesFromInfSectionA, SetupInstallServicesFromInfSectionExA,
    SetupInstallServicesFromInfSectionExW, SetupInstallServicesFromInfSectionW,
};

#[derive(Default)]
pub(in super::super) struct Row {
    pub key: String,
    pub fields: Vec<String>,
}
impl Row {
    pub fn get(&self, index: usize) -> &str {
        self.fields.get(index).map_or("", String::as_str)
    }
    pub(in super::super) fn number(&self, index: usize) -> Api<u32> {
        let s = self.get(index);
        if s.is_empty() {
            Ok(0)
        } else {
            integer(s)
        }
    }
}

fn integer(value: &str) -> Api<u32> {
    let raw = value.trim();
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).map_err(|_| ERROR_INVALID_DATA)
    } else if raw.starts_with('-') {
        raw.parse::<i32>()
            .map(|n| n as u32)
            .map_err(|_| ERROR_INVALID_DATA)
    } else {
        raw.parse().map_err(|_| ERROR_INVALID_DATA)
    }
}

pub(in super::super) fn rows(h: HANDLE, section: &str) -> Api<Vec<Row>> {
    if section.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut entries = Vec::new();
    let mut found = false;
    let mut bytes = 0;
    for file in files(h)? {
        let Some(index) = file.section_index(section) else {
            continue;
        };
        found = true;
        for line in &file.sections[index].lines {
            let mut row = Row::default();
            if let Some(key) = line
                .field(0)
                .filter(|field| !line.values.first().is_some_and(|v| std::ptr::eq(v, *field)))
            {
                row.key = file.expand(&key.text);
            }
            file_sections::account_bytes(&mut bytes, row.key.len() + std::mem::size_of::<Row>())?;
            for field in &line.values {
                let value = file.expand(&field.text);
                file_sections::account_bytes(
                    &mut bytes,
                    value.len() + std::mem::size_of::<String>(),
                )?;
                row.fields.push(value);
            }
            entries.push(row)
        }
    }
    if !found {
        return Err(SECTION_NOT_FOUND);
    }
    Ok(entries)
}

fn name<T: Unit>(text: *const T) -> Api<String> {
    T::input(text)
        .filter(|s| !s.is_empty())
        .ok_or(ERROR_INVALID_PARAMETER)
}

pub(in super::super) struct OpenInf(pub HANDLE);
impl OpenInf {
    pub fn open(path: &str) -> Api<Self> {
        let handle = unsafe { SetupOpenInfFileW(to_wide_z(path).as_ptr(), null(), 2, null_mut()) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(last_error());
        }
        Ok(Self(handle))
    }
    pub fn actual(&self, section: &str) -> Api<String> {
        file_sections::text(|out, cap, len| unsafe {
            SetupDiGetActualSectionToInstallW(
                self.0,
                to_wide_z(section).as_ptr(),
                out,
                cap,
                len,
                null_mut(),
            )
        })
    }
}
impl Drop for OpenInf {
    fn drop(&mut self) {
        SetupCloseInfFile(self.0)
    }
}
