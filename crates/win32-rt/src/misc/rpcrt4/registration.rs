//! COM proxy DLL self-registration in the process-local guest registry.
//! Key names and ProxyFileInfo layout adapted from Wine 12.0-rc2
//! dlls/rpcrt4/cpsf.c and include/rpcproxy.h, Copyright 2001 Ove Kåven,
//! TransGaming Technologies. LGPL-2.1-or-later.
//!
//! Microsoft COM Self-Registration requires retaining unrelated class
//! metadata on removal. Delete only matching proxy values, never trees.
//! Registration does not load a server, start COM or install a transport.

mod registry;

use super::{accessible, binding, ndr, Uuid, MAX_STRING};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE};
use registry::Batch;
use std::collections::BTreeMap;
use std::sync::Mutex;

const E_HANDLE: i32 = 0x8007_0006u32 as i32;
const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
type Result<T> = std::result::Result<T, i32>;

#[derive(PartialEq, Eq)]
struct Interface {
    name: Option<String>,
    methods: u32,
}

struct Registration {
    clsid: Uuid,
    interfaces: BTreeMap<Uuid, Interface>,
}

unsafe fn field<T: Copy>(base: usize, offset: usize) -> Result<T> {
    ndr::read(base, offset).map_err(|_| E_POINTER)
}

impl Registration {
    unsafe fn read(files: usize, clsid: usize) -> Result<Self> {
        let mut class = if clsid == 0 {
            None
        } else {
            Some(field::<Uuid>(clsid, 0)?)
        };
        let mut interfaces = BTreeMap::new();
        let mut remaining = ndr::LIMIT;
        for index in 0.. {
            let file = field::<usize>(files, index * 8)?;
            if file == 0 {
                break;
            }
            remaining = remaining.checked_sub(80).ok_or(E_OUTOFMEMORY)?;
            // Only the public table metadata is needed. IID lookup and
            // method pointers are never called during registration.
            let [stubs, names] = field::<[usize; 2]>(file, 8)?;
            let [count, version] = field::<[u16; 2]>(file, 40)?;
            if !matches!(version, 1 | 2) {
                log::warn!("NdrDllRegisterProxy/NdrDllUnregisterProxy: unsupported ProxyFileInfo version {version}");
                return Err(E_NOTIMPL);
            }
            let count = usize::from(count);
            if index == 0 && count == 0 && class.is_none() {
                return Err(E_NOINTERFACE);
            }
            if count != 0
                && (!accessible(stubs, count * 8, false)
                    || names != 0 && !accessible(names, count * 8, false))
            {
                return Err(E_POINTER);
            }
            for i in 0..count {
                remaining = remaining.checked_sub(512).ok_or(E_OUTOFMEMORY)?;
                let stub = field::<usize>(stubs, 8 * i)?;
                let iid = field::<Uuid>(field(stub, 0)?, 0)?;
                let methods = field::<u32>(stub, 16)?;
                if iid == [0; 16] || !(3..=u16::MAX as u32).contains(&methods) {
                    return Err(E_INVALIDARG);
                }
                class.get_or_insert(iid);
                let name = if names != 0 {
                    field::<usize>(names, 8 * i)?
                } else {
                    0
                };
                let name = if name == 0 {
                    None
                } else {
                    let bytes = binding::bounded(name as *const u8, MAX_STRING)
                        .map_err(|_| E_INVALIDARG)?;
                    // The virtual registry's RegSetValueExA uses UTF-8.
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    remaining = remaining.checked_sub(text.len() * 3).ok_or(E_OUTOFMEMORY)?;
                    Some(text)
                };
                let entry = Interface { name, methods };
                if let Some(existing) = interfaces.get(&iid) {
                    if existing != &entry {
                        return Err(E_INVALIDARG);
                    }
                } else {
                    interfaces.insert(iid, entry);
                }
            }
        }
        if interfaces.is_empty() {
            return Err(E_NOINTERFACE);
        }
        let clsid = class.ok_or(E_NOINTERFACE)?;
        if clsid == [0; 16] {
            return Err(E_INVALIDARG);
        }
        Ok(Self { clsid, interfaces })
    }

    unsafe fn apply(&self, root: HANDLE, module: &str, remove: bool) -> Result<()> {
        // The per-call metadata snapshot and module name have already
        // been resolved. No guest code runs under this serialization lock.
        static REGISTRATION: Mutex<()> = Mutex::new(());
        let _guard = crate::thread::defer_lock(&REGISTRATION);
        let mut batch = Batch::new(root, remove)?;
        let clsid = crate::misc::guid_string(self.clsid.as_ptr());
        let class = format!(r"CLSID\{clsid}");
        let server = format!(r"{class}\InprocServer32");
        if remove && !batch.owns(&server, module)? {
            return Ok(());
        }
        for (iid, interface) in &self.interfaces {
            let name = crate::misc::guid_string(iid.as_ptr());
            let key = format!(r"Interface\{name}");
            let proxy = format!(r"{key}\ProxyStubClsid32");
            if remove && !batch.owns(&proxy, &clsid)? {
                continue;
            }
            if let Some(name) = &interface.name {
                batch.edit(&key, &[("", name)])?;
            } else {
                batch.edit(&key, &[])?;
            }
            batch.edit(&proxy, &[("", &clsid)])?;
            batch.edit(
                &format!(r"{key}\NumMethods"),
                &[("", &interface.methods.to_string())],
            )?;
        }
        batch.edit(&class, &[("", "PSFactoryBuffer")])?;
        batch.edit(&server, &[("", module), ("ThreadingModel", "Both")])?;
        batch.finish()
    }
}

pub(super) unsafe fn update(module: usize, files: usize, clsid: usize, remove: bool) -> i32 {
    if module == 0 {
        return E_HANDLE;
    }
    let Some(path) = crate::try_loader().and_then(|loader| loader.module_path(Some(module))) else {
        return E_HANDLE;
    };
    if path.is_empty() || path.contains('\0') || path.len() > MAX_STRING {
        return E_HANDLE;
    }
    Registration::read(files, clsid)
        .and_then(|registration| registration.apply(HKCR, &path, remove))
        .map_or_else(|status| status, |()| 0)
}

#[cfg(test)]
mod tests;
