//! Local NT display-manager objects, without VidPN ownership or broker connections.
//! dxgkrnl.sys AMD64 26100.863: DxgkDispMgrCreate (0x3b8b30) captures
//! 24 bytes, creates an object using the caller's attributes, inserts it
//! with the requested access and writes the handle at +16. Creation alone
//! confers no right to acquire an ordinary desktop target (0x3c5280).

use super::{
    guest, packet, read, Result, ACCESS_DENIED, INVALID, NO_MEMORY, STATUS_SUCCESS, UNSUPPORTED,
};
use crate::handles::{self, KObject};
use crate::heap::OutputSpan;
use crate::kernel32::threads::DuplicateError;
use crate::ntdll::{
    self, STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_EXISTS, STATUS_OBJECT_TYPE_MISMATCH,
};
use crate::types::{HANDLE, NTSTATUS};
use std::any::Any;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

// CreateDxgkSharedObjectTypes 0x1ceb61, GENERIC_MAPPING at RVA 0x101b60.
pub(crate) const TYPE_NAME: &str = "DxgkDisplayManagerObject";
pub(crate) const VALID_ACCESS: u32 = 0x001f_0000;
pub(crate) const MAPPING: [u32; 4] = [0x20000, 0x20000, 0x20000, VALID_ACCESS];
const OBJ_INHERIT: u32 = 2;
const OBJ_CASE_INSENSITIVE: u32 = 0x40;
const OBJ_OPENIF: u32 = 0x80;
const MAX_MANAGERS: usize = 1024;
static LIVE: AtomicUsize = AtomicUsize::new(0);

fn normalize(desired: u32) -> Option<u32> {
    let mut access = desired & 0x0fff_ffff;
    for (i, grant) in MAPPING.iter().enumerate() {
        if desired & (0x8000_0000 >> i) != 0 {
            access |= grant;
        }
    }
    (access & !VALID_ACCESS == 0).then_some(access)
}

struct Manager {
    name: Option<String>,
    open: AtomicUsize,
}

impl Drop for Manager {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

impl KObject for Manager {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn has_open_handles(&self) -> bool {
        self.open.load(Ordering::Acquire) != 0
    }
}

// The namespace owns the manager; duplicate handles can have distinct grants.
struct Grant {
    target: Arc<dyn KObject>,
    access: u32,
}

impl Grant {
    fn manager(&self) -> &Manager {
        self.target
            .as_any()
            .downcast_ref()
            .expect("display manager grant")
    }
}

impl KObject for Grant {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn on_handle_open(&self) {
        self.manager().open.fetch_add(1, Ordering::AcqRel);
    }
    fn on_handle_close(&self) {
        let mgr = self.manager();
        if mgr.open.fetch_sub(1, Ordering::AcqRel) == 1 {
            if let Some(name) = &mgr.name {
                handles::unregister_named_object(name, Arc::as_ptr(&self.target).cast(), &mgr.open);
            }
        }
    }
    fn has_open_handles(&self) -> bool {
        self.manager().has_open_handles()
    }
}

pub(crate) fn identity(obj: &Arc<dyn KObject>) -> &Arc<dyn KObject> {
    obj.as_any()
        .downcast_ref::<Grant>()
        .map_or(obj, |g| &g.target)
}

pub(crate) fn duplicate_grant(
    obj: Arc<dyn KObject>,
    desired: u32,
) -> std::result::Result<Arc<dyn KObject>, DuplicateError> {
    let Some(g) = obj.as_any().downcast_ref::<Grant>() else {
        return Ok(obj);
    };
    let access = normalize(desired)
        .filter(|mask| mask & !g.access == 0)
        .ok_or(DuplicateError::AccessDenied)?;
    Ok(Arc::new(Grant {
        target: g.target.clone(),
        access,
    }))
}

pub(crate) fn basic_info(obj: &dyn KObject) -> Option<(u32, u32, u32)> {
    let g = obj.as_any().downcast_ref::<Grant>()?;
    let count = g.manager().open.load(Ordering::Acquire) as u32;
    Some((g.access, count, count.saturating_add(1)))
}

pub(crate) fn name(obj: &dyn KObject) -> Option<&str> {
    obj.as_any()
        .downcast_ref::<Grant>()?
        .manager()
        .name
        .as_deref()
}

fn acquire(name: Option<String>, attrs: u32, access: u32) -> Result<(HANDLE, NTSTATUS)> {
    let flags = if attrs & OBJ_INHERIT != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let insert = |target| handles::insert_with_flags(Arc::new(Grant { target, access }), flags);
    let mut names = crate::thread::defer_lock(handles::named_objects());
    if let Some(key) = name.as_deref() {
        if let Some(existing) =
            ntdll::find_named_object(&names, key, attrs & OBJ_CASE_INSENSITIVE != 0)
        {
            if !existing.as_any().is::<Manager>() {
                return Err(STATUS_OBJECT_TYPE_MISMATCH);
            }
            if attrs & OBJ_OPENIF == 0 {
                return Err(STATUS_OBJECT_NAME_COLLISION);
            }
            return Ok((insert(existing.clone()), STATUS_OBJECT_NAME_EXISTS));
        }
    }
    LIVE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        (n < MAX_MANAGERS).then_some(n + 1)
    })
    .map_err(|_| NO_MEMORY)?;
    let mgr = Arc::new(Manager {
        name: name.clone(),
        open: AtomicUsize::new(0),
    });
    let handle = insert(mgr.clone());
    if let Some(key) = name {
        names.insert(key, mgr);
    }
    Ok((handle, STATUS_SUCCESS))
}

unsafe fn create(p: *mut u8) -> Result<NTSTATUS> {
    packet(p, 24, false)?;
    let slot = p.add(16).cast::<HANDLE>();
    let out = OutputSpan::capture(slot as usize, 8, |a, n| unsafe { guest::valid(a, n, true) })
        .ok_or(INVALID)?;
    if read::<u32>(p, 12) != 0 {
        return Err(UNSUPPORTED);
    }
    let access = normalize(read(p, 8)).ok_or(ACCESS_DENIED)?;
    let (attrs, name) = ntdll::kmt_attributes(read(p, 0))?;
    let (handle, status) = acquire(name, attrs, access)?;
    if !out.publish(None, || slot.write_unaligned(handle)) {
        handles::close(handle);
        return Err(INVALID);
    }
    Ok(status)
}

pub unsafe extern "win64" fn NtGdiDdDDIDispMgrCreate(p: *mut u8) -> NTSTATUS {
    create(p).unwrap_or_else(|err| err)
}

// dxgkrnl 26100.863 402fd0..40321c. Operation 1 with ConnectBroker
// clear only references the two typed objects with the required grants.
pub unsafe extern "win64" fn NtDxgkDispMgrOperation(p: *const u8) -> NTSTATUS {
    let Ok(packet) = crate::kernel32::guest::read::<32>(p) else {
        return INVALID;
    };
    let p = packet.as_ptr();
    let handle = read::<HANDLE>(p, 8);
    if handle == handles::CURRENT_PROCESS || handle == handles::CURRENT_THREAD {
        return STATUS_OBJECT_TYPE_MISMATCH;
    }
    let Some(manager) = handles::get(handle) else {
        return ntdll::STATUS_INVALID_HANDLE;
    };
    let Some(grant) = manager.as_any().downcast_ref::<Grant>() else {
        return STATUS_OBJECT_TYPE_MISMATCH;
    };
    if grant.access & 0x20000 == 0 {
        return ACCESS_DENIED;
    }
    if read::<u32>(p, 0) != 1 {
        return INVALID;
    }
    let _port = match ntdll::lpc::reference_full_port(read(p, 16)) {
        Ok(port) => port,
        Err(status) => return status,
    };
    if read::<u32>(p, 24) != 0 {
        return ACCESS_DENIED;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;

    #[test]
    fn port_validation_precedes_the_broker_privilege_check() {
        unsafe {
            let (manager, _) = acquire(None, 0, 0x20000).unwrap();
            let mut port = std::ptr::null_mut();
            assert_eq!(ntdll::NtCreatePort(&mut port, std::ptr::null(), 64, 160, 0), 0);
            let mut packet = [1usize, manager as usize, port as usize, 0];
            assert_eq!(NtDxgkDispMgrOperation(packet.as_ptr().cast()), STATUS_SUCCESS);
            packet[3] = 256;
            assert_eq!(NtDxgkDispMgrOperation(packet.as_ptr().cast()), ACCESS_DENIED);
            assert!(handles::close(port));
            assert_eq!(NtDxgkDispMgrOperation(packet.as_ptr().cast()), ntdll::STATUS_INVALID_HANDLE);
            assert!(handles::close(manager));
        }
    }

    #[test]
    fn manager_grants_preserve_identity_and_refuse_elevation() {
        unsafe {
            let mut packet = [0u8; 25];
            let p = packet.as_mut_ptr().add(1);
            assert_eq!(NtGdiDdDDIDispMgrCreate(std::ptr::null_mut()), INVALID);
            p.add(8).cast::<u32>().write_unaligned(1);
            assert_eq!(NtGdiDdDDIDispMgrCreate(p), ACCESS_DENIED);
            p.add(8).cast::<u32>().write_unaligned(0x1000_0000);
            assert_eq!(NtGdiDdDDIDispMgrCreate(p), STATUS_SUCCESS);
            let h = read::<HANDLE>(p, 16);
            let mut dup = std::ptr::null_mut();
            assert_eq!(
                ntdll::NtDuplicateObject(
                    CURRENT_PROCESS,
                    h,
                    CURRENT_PROCESS,
                    &mut dup,
                    0x8000_0000,
                    0,
                    0
                ),
                STATUS_SUCCESS
            );
            assert_eq!(ntdll::NtCompareObjects(h, dup), STATUS_SUCCESS);
            assert_eq!(
                basic_info(&*handles::get(dup).unwrap()),
                Some((0x20000, 2, 3))
            );
            let mut denied = h;
            assert_eq!(
                ntdll::NtDuplicateObject(
                    CURRENT_PROCESS,
                    dup,
                    CURRENT_PROCESS,
                    &mut denied,
                    VALID_ACCESS,
                    0,
                    0
                ),
                ACCESS_DENIED
            );
            assert!(denied.is_null());
            assert!(handles::close(h));
            assert_eq!(
                basic_info(&*handles::get(dup).unwrap()),
                Some((0x20000, 1, 2))
            );
            assert!(handles::close(dup));
        }
    }
}
