//! Use the same guest HKCR as CoGetPSClsid. Keep previous typed bytes for
//! rollback until all values have been written. Each opened key is owned.

use super::{Result, E_OUTOFMEMORY};
use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryInfoKeyW,
    RegQueryValueExW, RegSetValueExW,
};
use crate::strings::to_wide_z;
use crate::types::HANDLE;
use std::ptr::null_mut;

const FILE_NOT_FOUND: u32 = 2;
const KEY_ACCESS: u32 = 0x2001f; // KEY_READ | KEY_WRITE
const REG_SZ: u32 = 1;

fn status(error: u32) -> Result<()> {
    match error {
        0 => Ok(()),
        _ => Err((0x8007_0000 | (error & 0xffff)) as i32),
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Value {
    pub(super) ty: u32,
    pub(super) bytes: Vec<u8>,
}

impl Value {
    pub(super) fn string(text: &str) -> Self {
        let bytes = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        Self { ty: REG_SZ, bytes }
    }
}

pub(super) struct Key(pub(super) HANDLE);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    pub(super) unsafe fn open(root: HANDLE, path: &str) -> Result<Option<Self>> {
        let mut key = null_mut();
        match RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, KEY_ACCESS, &mut key) {
            FILE_NOT_FOUND => Ok(None),
            code => status(code).map(|()| Some(Self(key))),
        }
    }

    pub(super) unsafe fn create(root: HANDLE, path: &str) -> Result<(Self, bool)> {
        let mut key = null_mut();
        let mut disposition = 0;
        status(RegCreateKeyExW(
            root,
            to_wide_z(path).as_ptr(),
            0,
            null_mut(),
            0,
            KEY_ACCESS,
            null_mut(),
            &mut key,
            &mut disposition,
        ))?;
        Ok((Self(key), disposition == 1))
    }

    pub(super) unsafe fn read(&self, name: &str, budget: usize) -> Result<Option<Value>> {
        let name = to_wide_z(name);
        let mut ty = 0;
        let mut len = 0;
        let result = RegQueryValueExW(
            self.0,
            name.as_ptr(),
            null_mut(),
            &mut ty,
            null_mut(),
            &mut len,
        );
        if result == FILE_NOT_FOUND {
            return Ok(None);
        }
        status(result)?;
        if len as usize > budget {
            return Err(E_OUTOFMEMORY);
        }
        let mut bytes = vec![0; len as usize];
        status(RegQueryValueExW(
            self.0,
            name.as_ptr(),
            null_mut(),
            &mut ty,
            bytes.as_mut_ptr(),
            &mut len,
        ))?;
        bytes.truncate(len as usize);
        Ok(Some(Value { ty, bytes }))
    }

    pub(super) unsafe fn set(&self, name: &str, value: Option<&Value>) -> Result<()> {
        let name = to_wide_z(name);
        if let Some(value) = value {
            status(RegSetValueExW(
                self.0,
                name.as_ptr(),
                0,
                value.ty,
                value.bytes.as_ptr(),
                value.bytes.len() as u32,
            ))
        } else {
            match RegDeleteValueW(self.0, name.as_ptr()) {
                FILE_NOT_FOUND => Ok(()),
                code => status(code),
            }
        }
    }

    unsafe fn delete_empty(root: HANDLE, path: &str) -> Result<()> {
        let Some(key) = Self::open(root, path)? else {
            return Ok(());
        };
        let mut children = 0;
        let mut values = 0;
        status(RegQueryInfoKeyW(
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
        ))?;
        if children == 0 && values == 0 {
            drop(key);
            match RegDeleteKeyW(root, to_wide_z(path).as_ptr()) {
                FILE_NOT_FOUND => (),
                code => status(code)?,
            }
        }
        Ok(())
    }
}

struct Change {
    name: &'static str,
    before: Option<Value>,
    after: Option<Value>,
}

struct Node {
    path: String,
    created: bool,
    changes: Vec<Change>,
}

pub(super) struct Batch {
    root: Key,
    remove: bool,
    nodes: Vec<Node>,
    remaining: usize,
}

impl Batch {
    pub(super) unsafe fn new(root: HANDLE, remove: bool) -> Result<Self> {
        // Pin the current predefined-root override throughout this batch.
        let (root, _) = Key::create(root, "")?;
        Ok(Self {
            root,
            remove,
            nodes: Vec::new(),
            remaining: super::ndr::LIMIT,
        })
    }

    pub(super) unsafe fn owns(&self, path: &str, identity: &str) -> Result<bool> {
        let Some(key) = Key::open(self.root.0, path)? else {
            return Ok(false);
        };
        Ok(key.read("", self.remaining)? == Some(Value::string(identity)))
    }

    pub(super) unsafe fn edit(
        &mut self,
        path: &str,
        values: &[(&'static str, &str)],
    ) -> Result<()> {
        let (key, created) = if self.remove {
            let Some(key) = Key::open(self.root.0, path)? else {
                return Ok(());
            };
            (key, false)
        } else {
            Key::create(self.root.0, path)?
        };
        self.nodes.push(Node {
            path: path.into(),
            created,
            changes: Vec::new(),
        });
        let node = self.nodes.last_mut().unwrap();
        for &(name, text) in values {
            let before = key.read(name, self.remaining)?;
            let value = Value::string(text);
            let matches = before.as_ref() == Some(&value);
            let after = if self.remove {
                if !matches {
                    continue; // The value has been replaced since registration.
                }
                None
            } else {
                if matches {
                    continue; // Re-registration of an unchanged entry.
                }
                Some(value)
            };
            self.remaining -= before.as_ref().map_or(0, |old| old.bytes.len());
            key.set(name, after.as_ref())?;
            node.changes.push(Change {
                name,
                before,
                after,
            });
        }
        Ok(())
    }

    pub(super) unsafe fn finish(mut self) -> Result<()> {
        if self.remove {
            for node in self.nodes.iter().rev() {
                Key::delete_empty(self.root.0, &node.path)?;
            }
        }
        self.nodes.clear();
        Ok(())
    }

    unsafe fn restore(&self, node: &Node) -> Result<()> {
        if !node.changes.is_empty() {
            let (key, _) = Key::create(self.root.0, &node.path)?;
            for change in node.changes.iter().rev() {
                // Never undo a later edit made by another registry user.
                if key.read(change.name, super::ndr::LIMIT)? == change.after {
                    key.set(change.name, change.before.as_ref())?;
                }
            }
        }
        if node.created {
            Key::delete_empty(self.root.0, &node.path)?;
        }
        Ok(())
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        for node in self.nodes.iter().rev() {
            if let Err(status) = unsafe { self.restore(node) } {
                log::warn!("COM proxy registry rollback failed with HRESULT {status:#x}");
            }
        }
    }
}
