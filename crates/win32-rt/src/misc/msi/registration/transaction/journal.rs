// SPDX-License-Identifier: LGPL-2.1-or-later
//! Undo records for guest Installer keys only. Capture the previous bytes,
//! including their registry type and terminators, and undo in reverse order.
//! Never remove a subtree or overwrite a value changed by another guest API.

use super::*;
use crate::advapi32::{
    registry_create_inheriting_with_disposition, RegDeleteKeyW, RegDeleteValueW, RegQueryInfoKeyW,
    RegQueryValueExW, RegRenameKey, RegSetValueExW,
};

#[derive(Clone, Eq, PartialEq)]
struct Value {
    kind: u32,
    bytes: Vec<u8>,
}

fn status(rc: u32) -> Result<(), u32> {
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(rc)
    }
}

fn read(key: &Key, name: &str) -> Result<Option<Value>, u32> {
    let name = to_wide_z(name);
    let (mut size, mut kind) = (0, 0);
    let query = |buf, size: &mut u32, kind: &mut u32| unsafe {
        RegQueryValueExW(key.0, name.as_ptr(), null_mut(), kind, buf, size)
    };
    match query(null_mut(), &mut size, &mut kind) {
        ERROR_FILE_NOT_FOUND => return Ok(None),
        rc => status(rc)?,
    }
    if size > 1024 * 1024 {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    let mut bytes = vec![0; size as usize];
    status(query(bytes.as_mut_ptr(), &mut size, &mut kind))?;
    bytes.truncate(size as usize);
    Ok(Some(Value { kind, bytes }))
}

fn write(key: &Key, name: &str, value: Option<&Value>) -> Result<(), u32> {
    let name = to_wide_z(name);
    status(unsafe {
        match value {
            Some(v) => RegSetValueExW(
                key.0,
                name.as_ptr(),
                0,
                v.kind,
                v.bytes.as_ptr(),
                v.bytes.len() as u32,
            ),
            None => RegDeleteValueW(key.0, name.as_ptr()),
        }
    })
}

fn open(hive: HANDLE, path: &str) -> Result<Key, u32> {
    let mut key = null_mut();
    status(unsafe { RegOpenKeyExW(hive, to_wide_z(path).as_ptr(), 0, 0x2011b, &mut key) })?;
    Ok(Key(key))
}

fn create(hive: HANDLE, path: &str) -> Result<(Key, bool), u32> {
    let mut key = null_mut();
    let mut how = 0;
    status(unsafe {
        registry_create_inheriting_with_disposition(
            hive,
            to_wide_z(path).as_ptr(),
            0x2011b,
            &mut key,
            &mut how,
        )
    })?;
    Ok((Key(key), how == 1))
}

fn delete_empty(hive: HANDLE, path: &str) -> Result<(), u32> {
    let key = open(hive, path)?;
    let (mut children, mut values) = (0, 0);
    status(unsafe {
        RegQueryInfoKeyW(
            key.0,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut children,
            null_mut(),
            null_mut(),
            &mut values,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    })?;
    if children != 0 || values != 0 {
        return Err(ERROR_INSTALL_FAILURE);
    }
    drop(key);
    status(unsafe { RegDeleteKeyW(hive, to_wide_z(path).as_ptr()) })
}

enum Undo {
    Value {
        name: String,
        before: Option<Value>,
        after: Option<Value>,
    },
    Created,
    Removed,
    Renamed(String),
}

struct Entry {
    hive: usize,
    path: String,
    undo: Undo,
}

impl Entry {
    fn restore(self) -> Result<(), u32> {
        let hive = self.hive as HANDLE;
        match self.undo {
            Undo::Created => delete_empty(hive, &self.path),
            Undo::Renamed(old) => status(unsafe {
                RegRenameKey(
                    hive,
                    to_wide_z(&self.path).as_ptr(),
                    to_wide_z(&old).as_ptr(),
                )
            }),
            Undo::Removed => {
                if !create(hive, &self.path)?.1 {
                    return Err(ERROR_INSTALL_FAILURE);
                }
                Ok(())
            }
            Undo::Value {
                name,
                before,
                after,
            } => {
                let key = open(hive, &self.path)?;
                if read(&key, &name)? != after {
                    return Err(ERROR_INSTALL_FAILURE);
                }
                write(&key, &name, before.as_ref())
            }
        }
    }
}

#[derive(Default)]
pub(in crate::misc::msi::registration) struct Journal(Vec<Entry>);

impl Journal {
    fn remember(&mut self, hive: HANDLE, path: &str, undo: Undo) {
        self.0.push(Entry {
            hive: hive as usize,
            path: path.to_owned(),
            undo,
        });
    }

    fn set(
        &mut self,
        hive: HANDLE,
        path: &str,
        name: &str,
        after: Option<Value>,
    ) -> Result<(), u32> {
        if (hive != HKLM && hive != HKCU)
            || path.is_empty()
            || name.contains('\0')
            || after.as_ref().is_some_and(|v| v.bytes.len() > 1024 * 1024)
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let key = match open(hive, path) {
            Ok(key) => key,
            Err(ERROR_FILE_NOT_FOUND) => {
                if after.is_none() {
                    return Ok(());
                }
                // Track each new intermediate key. A later rollback must
                // not leave a phantom product or patch registration.
                for (i, _) in path.match_indices('\\') {
                    let prefix = &path[..i];
                    if create(hive, prefix)?.1 {
                        self.remember(hive, prefix, Undo::Created);
                    }
                }
                let (key, created) = create(hive, path)?;
                if created {
                    self.remember(hive, path, Undo::Created);
                }
                key
            }
            Err(error) => return Err(error),
        };
        let before = read(&key, name)?;
        if before != after {
            write(&key, name, after.as_ref())?;
            self.remember(
                hive,
                path,
                Undo::Value {
                    name: name.to_owned(),
                    before,
                    after,
                },
            );
        }
        Ok(())
    }

    pub(in crate::misc::msi::registration) fn text(
        &mut self,
        hive: HANDLE,
        path: &str,
        name: &str,
        text: &str,
    ) -> Result<(), u32> {
        if text.contains('\0') {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let bytes = to_wide_z(text)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        self.set(hive, path, name, Some(Value { kind: 1, bytes }))
    }

    // Rename a complete guest SID tree in one registry operation so open
    // keys and native value types survive both the change and its inverse.
    pub(in crate::misc::msi::registration) fn move_user(
        &mut self,
        branch: &str,
        from: &str,
        to: &str,
    ) -> Result<(), u32> {
        if !matches!(branch, "UserData" | "Managed")
            || [from, to].iter().any(|s| {
                !s.starts_with("S-1-") || *s == LOCAL_SYSTEM || s.contains(['\\', '/', '\0'])
            })
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let parent = format!(r"{INSTALLER}\{branch}");
        let old = to_wide_z(&format!(r"{parent}\{from}"));
        match unsafe { RegRenameKey(HKLM, old.as_ptr(), to_wide_z(to).as_ptr()) } {
            ERROR_FILE_NOT_FOUND => return Ok(()),
            rc => status(rc)?,
        }
        self.remember(
            HKLM,
            &format!(r"{parent}\{to}"),
            Undo::Renamed(from.to_owned()),
        );
        Ok(())
    }

    pub(in crate::misc::msi::registration) fn multi(
        &mut self,
        hive: HANDLE,
        path: &str,
        name: &str,
        values: &[&str],
    ) -> Result<(), u32> {
        if values.is_empty() || values.iter().any(|s| s.is_empty() || s.contains('\0')) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let bytes = values
            .iter()
            .flat_map(|s| to_wide_z(s))
            .chain([0u16])
            .flat_map(u16::to_le_bytes)
            .collect();
        self.set(hive, path, name, Some(Value { kind: 7, bytes }))
    }

    pub(in crate::misc::msi::registration) fn dword(
        &mut self,
        hive: HANDLE,
        path: &str,
        name: &str,
        n: u32,
    ) -> Result<(), u32> {
        self.set(
            hive,
            path,
            name,
            Some(Value {
                kind: 4,
                bytes: n.to_le_bytes().to_vec(),
            }),
        )
    }

    pub(in crate::misc::msi::registration) fn clear(
        &mut self,
        hive: HANDLE,
        path: &str,
        name: &str,
    ) -> Result<(), u32> {
        self.set(hive, path, name, None)
    }

    pub(in crate::misc::msi::registration) fn remove_empty(
        &mut self,
        hive: HANDLE,
        path: &str,
    ) -> Result<(), u32> {
        delete_empty(hive, path)?;
        self.remember(hive, path, Undo::Removed);
        Ok(())
    }

    pub(super) fn append(&mut self, mut additional: Self) {
        self.0.append(&mut additional.0);
    }

    pub(super) fn rollback(&mut self) -> Result<(), u32> {
        let mut result = Ok(());
        for entry in self.0.drain(..).rev() {
            if entry.restore().is_err() {
                result = Err(ERROR_INSTALL_FAILURE);
            }
        }
        result
    }
}
