//! Process-local KMT NT object handles. Based on Wine 12.0-rc2
//! dlls/win32u/{d3dkmt,tests/d3dkmt}.c and server/d3dkmt.c (Rémi Bernon
//! 2024-2025, Zhiyi Zhang 2019, LGPL-2.1-or-later). Object attributes
//! and name lifetime use the same runtime tables as NT synchronization.
//!
//! Name lookup supports the local NT directory. The attribute parser
//! rejects custom ACL and QoS requests. Never import a foreign handle or
//! export a host file descriptor through these calls.

use super::*;
use crate::handles::{self, KObject};
use crate::misc::win32u::{keyed_mutex, ObjectAttributes};
use std::any::Any;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const TYPE_MISMATCH: NTSTATUS = 0xc000_0024u32 as i32;
const NAME_NOT_FOUND: NTSTATUS = 0xc000_0034u32 as i32;
const NAME_COLLISION: NTSTATUS = 0xc000_0035u32 as i32;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const STANDARD_RIGHTS_ALL: u32 = 0x001f_0000;

pub(super) struct Shared {
    pub(super) resource: Option<Arc<allocation::Resource>>,
    pub(super) sync: Option<Arc<sync::Object>>,
    pub(super) mutex: Option<keyed_mutex::NtShare>,
    name: Option<String>,
    open: AtomicUsize,
    access: u32,
}

impl Shared {
    // Retain an unpublished bundle member under the caller's single KMT
    // registry snapshot. The bundle owns one open reference until extraction
    // handles and the bundle itself have independent lifetimes.
    pub(super) fn bundle_member(
        table: &Registry, token: u32, name: Option<String>, access: u32,
    ) -> Result<Arc<Self>> {
        let (resource, sync) = if let Some(res) = table.resources.get(&token) {
            table.device(res.device)?;
            (Some(res.share()?), None)
        } else {
            let local = table.sync.local.get(&token).ok_or(INVALID)?;
            if let Some(device) = local.device {
                table.device(device)?;
            }
            (None, Some(local.share()?))
        };
        Ok(Arc::new(Self {
            resource,
            sync,
            mutex: None,
            name,
            open: AtomicUsize::new(1),
            access: access | STANDARD_RIGHTS_ALL,
        }))
    }

    pub(super) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub(super) fn sync_only(&self) -> Result<&Arc<sync::Object>> {
        self.sync
            .as_ref()
            .filter(|_| self.resource.is_none())
            .ok_or(TYPE_MISMATCH)
    }

    pub(super) fn resource(&self) -> Result<&Arc<allocation::Resource>> {
        let resource = self.resource.as_ref().ok_or(TYPE_MISMATCH)?;
        resource.check_open()?;
        Ok(resource)
    }
}

impl KObject for Shared {
    fn type_name(&self) -> &'static str {
        if self.resource.is_some() {
            "DxgkSharedResource"
        } else {
            "DxgkSharedSyncObject"
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn on_handle_open(&self) {
        self.open.fetch_add(1, Ordering::AcqRel);
    }
    fn on_handle_close(&self) {
        if self.open.fetch_sub(1, Ordering::AcqRel) == 1 {
            if let Some(name) = &self.name {
                handles::unregister_named_object(
                    name,
                    self as *const Self as *const (),
                    &self.open,
                );
            }
        }
    }
    fn has_open_handles(&self) -> bool {
        self.open.load(Ordering::Acquire) != 0
    }
}

pub(crate) fn nt_name(obj: &dyn KObject) -> Option<String> {
    let name = obj.as_any().downcast_ref::<Shared>()?.name.as_deref()?;
    Some(format!(r"\BaseNamedObjects\{name}"))
}

pub(super) fn lookup(handle: HANDLE) -> Result<Arc<Shared>> {
    handles::get_as::<Shared>(handle).ok_or_else(|| {
        if handles::get(handle).is_some() {
            TYPE_MISMATCH
        } else {
            INVALID_HANDLE
        }
    })
}

fn handle_flags(attributes: u32) -> u32 {
    if attributes & 2 != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    }
}

unsafe fn share_objects(
    count: u32,
    entries: *const u32,
    attrs: *const ObjectAttributes,
    access: u32,
    output: *mut HANDLE,
) -> Result {
    if !matches!(count, 1 | 3) || !guest::valid(output as usize, 8, true) {
        return Err(INVALID);
    }
    packet(entries.cast(), count as usize * 4, false)?;
    let first = entries.read_unaligned();
    let table = registry();
    let resource = table.resources.get(&first).map(|r| r.share()).transpose()?;
    // The only supported composite is (resource, keyed mutex, sync).
    let (mutex, sync) = if count == 3 {
        let owner = table.resources.get(&first).ok_or(INVALID)?.device;
        let sync = table
            .sync
            .local
            .get(&entries.add(2).read_unaligned())
            .ok_or(INVALID)?;
        if sync.device != Some(owner) {
            return Err(INVALID);
        }
        let mutex = keyed_mutex::NtShare::retain(entries.add(1).read_unaligned())?;
        (Some(mutex), Some(sync.share()?))
    } else if resource.is_none() {
        (
            None,
            Some(table.sync.local.get(&first).ok_or(INVALID)?.share()?),
        )
    } else {
        (None, None)
    };
    drop(table);
    let (flags, name) = crate::ntdll::kmt_attributes(attrs.cast())?;
    if flags & !0x42 != 0 {
        return Err(unsupported("object creation flags"));
    }
    if access == 0 {
        return Err(ACCESS_DENIED);
    }
    let shared = Arc::new(Shared {
        resource,
        sync,
        mutex,
        name: name.clone(),
        open: AtomicUsize::new(0),
        access: access | STANDARD_RIGHTS_ALL,
    });
    let handle = if let Some(name) = name {
        let mut map = crate::thread::defer_lock(handles::named_objects());
        if map
            .iter()
            .any(|(n, o)| n.eq_ignore_ascii_case(&name) && o.has_open_handles())
        {
            return Err(NAME_COLLISION);
        }
        map.try_reserve(1).map_err(|_| NO_MEMORY)?;
        let handle = handles::insert_with_flags(shared.clone(), handle_flags(flags));
        map.insert(name, shared);
        handle
    } else {
        handles::insert_with_flags(shared, handle_flags(flags))
    };
    output.write_unaligned(handle);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIShareObjects(
    count: u32,
    entries: *const u32,
    attrs: *const ObjectAttributes,
    access: u32,
    output: *mut HANDLE,
) -> NTSTATUS {
    status(share_objects(count, entries, attrs, access, output))
}

unsafe fn open_name(p: *mut u8, resource: bool) -> Result {
    packet(p, 24, true)?;
    let access = read::<u32>(p, 0);
    let attrs = read::<*const ObjectAttributes>(p, 8);
    if attrs.is_null() {
        return Err(INVALID);
    }
    let (flags, name) = crate::ntdll::kmt_attributes(attrs.cast())?;
    let name = name.ok_or(INVALID)?;
    let map = crate::thread::defer_lock(handles::named_objects());
    let (_, existing) = map
        .iter()
        .find(|(n, o)| n.eq_ignore_ascii_case(&name) && o.has_open_handles())
        .ok_or(NAME_NOT_FOUND)?;
    let shared = existing
        .as_any()
        .downcast_ref::<Shared>()
        .ok_or(TYPE_MISMATCH)?;
    if resource != shared.resource.is_some() {
        return Err(TYPE_MISMATCH);
    }
    if resource {
        shared.resource()?;
    }
    if access == 0 || access & !(shared.access | MAXIMUM_ALLOWED) != 0 {
        return Err(ACCESS_DENIED);
    }
    let handle = handles::insert_with_flags(existing.clone(), handle_flags(flags));
    drop(map);
    write(p, 16, handle);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenNtHandleFromName(p: *mut u8) -> NTSTATUS {
    status(open_name(p, true))
}
pub unsafe extern "win64" fn NtGdiDdDDIOpenSyncObjectNtHandleFromName(p: *mut u8) -> NTSTATUS {
    status(open_name(p, false))
}

unsafe fn open_mutex(p: *mut u8) -> Result {
    packet(p, 32, true)?;
    let shared = lookup(read(p, 0))?;
    shared.resource()?;
    let mutex = shared.mutex.as_ref().ok_or(TYPE_MISMATCH)?;
    let size = read::<u32>(p, 24) as usize;
    let data = read::<*mut u8>(p, 16);
    if overlaps(p, 32, data, size) {
        return Err(INVALID);
    }
    let local = mutex.open(data, size)?;
    write(p, 8, local);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenKeyedMutexFromNtHandle(p: *mut u8) -> NTSTATUS {
    status(open_mutex(p))
}
