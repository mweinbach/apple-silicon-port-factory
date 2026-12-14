//! Guest AddReg / DelReg operations. Values, ownership and notifications
//! are handled by Advapi32. Adapted from Wine 12.0-rc2 dlls/setupapi/install.c,
//! copyright 2002 Alexandre Julliard for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_NOT_SUPPORTED};

const NO_CLOBBER: u32 = 2;
const DELETE_VALUE: u32 = 4;
const APPEND: u32 = 8;
const KEY_ONLY: u32 = 0x10;
const OVERWRITE_ONLY: u32 = 0x20;
const DELETE_STRING: u32 = 0x18002;
const DELREG_BIT: u32 = 0x8000;
const TYPE_MASK: u32 = 0xffff0001;

fn success(status: u32) -> Api<()> {
    if status != 0 {
        Err(status)
    } else {
        Ok(())
    }
}

fn missing_ok(status: u32) -> Api<()> {
    if status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        success(status)
    }
}

struct Key(HANDLE);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}
impl Key {
    unsafe fn open(root: HANDLE, sub: &str, create: bool) -> Api<Option<Self>> {
        let path = to_wide_z(sub);
        let mut key = null_mut();
        let status = if create {
            RegCreateKeyExW(
                root,
                path.as_ptr(),
                0,
                null_mut(),
                0,
                3,
                null_mut(),
                &mut key,
                null_mut(),
            )
        } else {
            RegOpenKeyExW(root, path.as_ptr(), 0, 3, &mut key)
        };
        if !create && status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        success(status)?;
        Ok(Some(Self(key)))
    }
    unsafe fn get(&self, name: LPCWSTR) -> Api<Option<(u32, Vec<u8>)>> {
        let (mut kind, mut n) = (0, 0);
        let status = RegQueryValueExW(self.0, name, null_mut(), &mut kind, null_mut(), &mut n);
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        success(status)?;
        if u64::from(n) > MAX_INF_BYTES {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut data = vec![0; n as usize];
        success(RegQueryValueExW(
            self.0,
            name,
            null_mut(),
            &mut kind,
            data.as_mut_ptr(),
            &mut n,
        ))?;
        data.truncate(n as usize);
        Ok(Some((kind, data)))
    }
    unsafe fn put(&self, name: LPCWSTR, kind: u32, data: &[u8]) -> Api<()> {
        let len = u32::try_from(data.len()).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        success(RegSetValueExW(self.0, name, 0, kind, data.as_ptr(), len))
    }
}

fn strings(fields: &[String]) -> Vec<u8> {
    let mut data = Vec::new();
    for text in fields.iter().filter(|s| !s.is_empty()) {
        data.extend(to_wide_z(text).into_iter().flat_map(u16::to_le_bytes));
    }
    if data.is_empty() {
        data.extend([0, 0])
    }
    data.extend([0, 0]);
    data
}
fn decode(data: &[u8]) -> Api<Vec<String>> {
    if data.len() % 2 != 0 || !data.ends_with(&[0, 0, 0, 0]) {
        return Err(ERROR_INVALID_DATA);
    }
    let units: Vec<_> = data
        .chunks_exact(2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .collect();
    let mut out = Vec::new();
    for entry in units[..units.len() - 2].split(|&n| n == 0) {
        if entry.is_empty() && units.len() != 2 {
            return Err(ERROR_INVALID_DATA);
        }
        out.push(String::from_utf16(entry).map_err(|_| ERROR_INVALID_DATA)?);
    }
    Ok(out)
}

pub(in super::super::super) fn data(flags: u32, values: &[String]) -> Api<(u32, Vec<u8>)> {
    let kind = match flags & TYPE_MASK {
        0 => REG_SZ,
        0x10000 => REG_MULTI_SZ,
        0x20000 => 2,
        1 => 3,
        0x10001 => 4,
        0x20001 => 0,
        binary if binary & 1 != 0 => binary >> 16,
        _ => return Err(ERROR_NOT_SUPPORTED),
    };
    let bytes = match kind {
        REG_SZ | 2 if values.len() <= 1 => to_wide_z(values.first().map_or("", String::as_str))
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect(),
        REG_SZ | 2 => return Err(ERROR_INVALID_DATA),
        REG_MULTI_SZ => strings(values),
        4 if values.len() == 1 => integer(&values[0])?.to_le_bytes().to_vec(),
        _ => {
            let binary = values
                .iter()
                .map(|field| {
                    let text = field
                        .strip_prefix("0x")
                        .or_else(|| field.strip_prefix("0X"))
                        .unwrap_or(field);
                    u8::from_str_radix(text, 16).map_err(|_| ERROR_INVALID_DATA)
                })
                .collect::<Api<Vec<u8>>>()?;
            if (kind == 4 && binary.len() != 4) || (kind == 11 && binary.len() != 8) {
                return Err(ERROR_INVALID_DATA);
            }
            binary
        }
    };
    Ok((kind, bytes))
}
enum Action {
    DeleteTree,
    DeleteValue,
    ModifyMulti { delete: bool, strings: Vec<String> },
    Create,
    Write(u32, Vec<u8>),
}

pub(super) struct Change {
    root: HANDLE,
    path: String,
    value: String,
    flags: u32,
    action: Action,
}
impl Change {
    fn parse(row: Row, delete: bool, relative: HANDLE) -> Api<Self> {
        if !row.key.is_empty() {
            return Err(ERROR_INVALID_DATA);
        }
        let root = match row.get(0).to_ascii_uppercase().as_str() {
            "HKCR" => 0x80000000usize as HANDLE,
            "HKCU" => 0x80000001usize as HANDLE,
            "HKLM" => 0x80000002usize as HANDLE,
            "HKU" => 0x80000003usize as HANDLE,
            "HKR" if !relative.is_null() => relative,
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        let path = row.get(1).to_owned();
        if !path.is_empty()
            && path
                .split('\\')
                .any(|s| s.is_empty() || matches!(s, "." | ".."))
        {
            return Err(ERROR_INVALID_DATA);
        }
        let value = row.get(2).to_owned();
        let flags = row.number(3)?;
        if flags & !(TYPE_MASK | DELREG_BIT | 0x3e | 0x1000 | 0x2000) != 0 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let vals = row.fields.get(4..).unwrap_or_default();
        let action = if delete && flags == DELETE_STRING {
            if vals.len() != 1 || vals[0].is_empty() {
                return Err(ERROR_INVALID_DATA);
            }
            Action::ModifyMulti {
                delete: true,
                strings: vals.to_owned(),
            }
        } else if delete || flags & (DELETE_VALUE | DELREG_BIT) != 0 {
            if delete && flags & 0xfe != 0 {
                return Err(ERROR_NOT_SUPPORTED);
            }
            if row.fields.len() < 3 || flags & KEY_ONLY != 0 {
                if path.is_empty() {
                    return Err(ERROR_ACCESS_DENIED);
                }
                Action::DeleteTree
            } else {
                Action::DeleteValue
            }
        } else if flags & (KEY_ONLY | 0x2000) != 0 {
            Action::Create
        } else if flags & APPEND != 0 {
            if flags & TYPE_MASK != 0x10000 {
                return Err(ERROR_INVALID_DATA);
            }
            Action::ModifyMulti {
                delete: false,
                strings: vals.to_owned(),
            }
        } else {
            let (kind, encoded) = data(flags, vals)?;
            Action::Write(kind, encoded)
        };
        Ok(Self {
            root,
            path,
            value,
            flags,
            action,
        })
    }

    pub(super) fn apply(self) -> Api<()> {
        unsafe {
            if matches!(self.action, Action::DeleteTree) {
                return missing_ok(RegDeleteTreeW(self.root, to_wide_z(&self.path).as_ptr()));
            }
            let create = self.flags & OVERWRITE_ONLY == 0
                && !matches!(
                    self.action,
                    Action::DeleteValue | Action::ModifyMulti { delete: true, .. }
                );
            let Some(key) = Key::open(self.root, &self.path, create)? else {
                return Ok(());
            };
            let name = to_wide_z(&self.value);
            let name = name.as_ptr();
            match self.action {
                Action::Create => return Ok(()),
                Action::DeleteValue => return missing_ok(RegDeleteValueW(key.0, name)),
                _ => {}
            }
            let previous = key.get(name)?;
            if (self.flags & NO_CLOBBER != 0 && previous.is_some() && self.flags != DELETE_STRING)
                || (self.flags & OVERWRITE_ONLY != 0 && previous.is_none())
            {
                return Ok(());
            }
            match self.action {
                Action::Write(kind, encoded) => key.put(name, kind, &encoded),
                Action::ModifyMulti {
                    delete,
                    strings: changes,
                } => {
                    let mut items = match previous {
                        Some((REG_MULTI_SZ, bytes)) => decode(&bytes)?,
                        None if delete => return Ok(()),
                        None => Vec::new(),
                        _ => return Err(ERROR_INVALID_DATA),
                    };
                    for entry in changes {
                        if delete {
                            items.retain(|s| !s.eq_ignore_ascii_case(&entry))
                        } else if !items.iter().any(|s| s.eq_ignore_ascii_case(&entry)) {
                            items.push(entry)
                        }
                    }
                    key.put(name, REG_MULTI_SZ, &strings(&items))
                }
                _ => Err(ERROR_INVALID_DATA),
            }
        }
    }
}

pub(super) fn collect(inf: HANDLE, section: &[Row], root: HANDLE) -> Api<Vec<Change>> {
    let mut list = Vec::new();
    let mut bytes = 0;
    for (key, delete) in [("DelReg", true), ("AddReg", false)] {
        for record in section.iter().filter(|r| r.key.eq_ignore_ascii_case(key)) {
            for target in &record.fields {
                for row in rows(inf, target)? {
                    let size: usize = row
                        .fields
                        .iter()
                        .map(|s| s.len() + std::mem::size_of::<String>())
                        .sum();
                    file_sections::account_bytes(
                        &mut bytes,
                        size * 2 + std::mem::size_of::<Change>(),
                    )?;
                    list.push(Change::parse(row, delete, root)?);
                }
            }
        }
    }
    Ok(list)
}
