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
use crate::kernel32::threads::DuplicateError;
use crate::misc::win32u::{keyed_mutex, ObjectAttributes};
use std::any::Any;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const TYPE_MISMATCH: NTSTATUS = 0xc000_0024u32 as i32;
const NAME_NOT_FOUND: NTSTATUS = 0xc000_0034u32 as i32;
const NAME_COLLISION: NTSTATUS = 0xc000_0035u32 as i32;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const READ_CONTROL: u32 = 0x0002_0000;
const STANDARD_RIGHTS_ALL: u32 = 0x001f_0000;
// CreateDxgkSharedObjectTypes 0x1ce9dc, DxgkCreateNtObjectType 0x1ced84,
// GENERIC_MAPPING at RVA 0x101b80.
pub(crate) const RESOURCE_TYPE_NAME: &str = "DxgkSharedResource";
pub(crate) const RESOURCE_VALID_ACCESS: u32 = 0x000f_0001;
pub(crate) const RESOURCE_MAPPING: [u32; 4] = [0x20000, 0x20001, 0x20000, RESOURCE_VALID_ACCESS];
const REALIZATION_ACCESS: u32 = RESOURCE_VALID_ACCESS;

fn normalize_resource_access(desired: u32) -> Option<u32> {
    let mut access = desired & 0x0fff_ffff;
    for (i, grant) in RESOURCE_MAPPING.iter().enumerate() {
        if desired & (0x8000_0000 >> i) != 0 {
            access |= grant;
        }
    }
    (access & !RESOURCE_VALID_ACCESS == 0).then_some(access)
}

pub(super) struct Shared {
    pub(super) resource: Option<Arc<allocation::Resource>>,
    pub(super) sync: Option<Arc<sync::Object>>,
    pub(super) mutex: Option<keyed_mutex::NtShare>,
    name: Option<String>,
    open: AtomicUsize,
    grants: AtomicUsize,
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
            grants: AtomicUsize::new(0),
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
            RESOURCE_TYPE_NAME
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

struct ResourceGrant {
    target: Arc<Shared>,
    access: u32,
}

impl ResourceGrant {
    fn new(target: Arc<Shared>, access: u32) -> Arc<Self> {
        target.grants.fetch_add(1, Ordering::AcqRel);
        Arc::new(Self { target, access })
    }
}

impl Drop for ResourceGrant {
    fn drop(&mut self) {
        self.target.grants.fetch_sub(1, Ordering::AcqRel);
    }
}

impl KObject for ResourceGrant {
    fn type_name(&self) -> &'static str {
        RESOURCE_TYPE_NAME
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn on_handle_open(&self) {
        self.target.on_handle_open();
    }
    fn on_handle_close(&self) {
        self.target.on_handle_close();
    }
    fn has_open_handles(&self) -> bool {
        self.target.has_open_handles()
    }
}

fn resolve_ref(obj: &dyn KObject) -> Option<(&Shared, u32)> {
    if let Some(grant) = obj.as_any().downcast_ref::<ResourceGrant>() {
        Some((&grant.target, grant.access))
    } else if let Some(shared) = obj.as_any().downcast_ref::<Shared>() {
        Some((shared, shared.access))
    } else {
        None
    }
}

fn lookup_grant(handle: HANDLE) -> Result<(Arc<Shared>, u32)> {
    let obj = handles::get(handle).ok_or(INVALID_HANDLE)?;
    if let Some(grant) = obj.as_any().downcast_ref::<ResourceGrant>() {
        return Ok((Arc::clone(&grant.target), grant.access));
    }
    if obj.as_any().is::<Shared>() {
        // SAFETY: type checked above; Arc<dyn KObject> -> Arc<Shared>.
        let shared = unsafe { Arc::from_raw(Arc::into_raw(obj) as *const Shared) };
        let access = shared.access;
        return Ok((shared, access));
    }
    Err(TYPE_MISMATCH)
}

pub(crate) fn nt_name(obj: &dyn KObject) -> Option<String> {
    let name = resolve_ref(obj)?.0.name.as_deref()?;
    Some(format!(r"\BaseNamedObjects\{name}"))
}

pub(crate) fn resource_identity(obj: &dyn KObject) -> Option<usize> {
    resolve_ref(obj)?
        .0
        .resource
        .as_ref()
        .map(|resource| Arc::as_ptr(resource) as usize)
}

pub(crate) fn resource_basic_info(obj: &dyn KObject) -> Option<(u32, u32, u32)> {
    let grant = obj.as_any().downcast_ref::<ResourceGrant>()?;
    let handles = grant.target.open.load(Ordering::Acquire) as u32;
    let refs = (Arc::strong_count(&grant.target) as u32)
        .saturating_sub(grant.target.grants.load(Ordering::Acquire) as u32);
    Some((
        grant.access,
        handles,
        refs.saturating_add(handles).saturating_add(1),
    ))
}

pub(crate) fn duplicate_resource_grant(
    obj: Arc<dyn KObject>,
    desired: u32,
) -> std::result::Result<Arc<dyn KObject>, DuplicateError> {
    let Some(grant) = obj.as_any().downcast_ref::<ResourceGrant>() else {
        return Ok(obj);
    };
    let explicit = desired & !MAXIMUM_ALLOWED;
    let mapped = normalize_resource_access(explicit)
        .filter(|mask| mask & !grant.access == 0)
        .ok_or(DuplicateError::AccessDenied)?;
    let access = if desired & MAXIMUM_ALLOWED != 0 {
        grant.access
    } else {
        mapped
    };
    if access == grant.access {
        return Ok(obj);
    }
    Ok(ResourceGrant::new(Arc::clone(&grant.target), access))
}

pub(super) fn lookup(handle: HANDLE) -> Result<Arc<Shared>> {
    let (shared, access) = lookup_grant(handle)?;
    if access & READ_CONTROL == 0 {
        return Err(ACCESS_DENIED);
    }
    Ok(shared)
}

/// Resolve and pin the exact shared resource for a composition buffer.
/// Sync-only handles and resources which can no longer be opened are invalid.
pub(crate) fn composition_resource(handle: HANDLE) -> Result<Arc<dyn KObject>> {
    let (shared, access) = lookup_grant(handle)?;
    shared.resource()?;
    if access & 0x000f_0000 != 0x000f_0000 {
        return Err(ACCESS_DENIED);
    }
    Ok(shared)
}

pub(in crate::misc::win32u) fn check_flip_resource(obj: &dyn KObject, luid: u64) -> Result {
    let (shared, access) = resolve_ref(obj).ok_or(TYPE_MISMATCH)?;
    if access & 0x000f_0000 != 0x000f_0000 || shared.resource()?.luid != luid {
        return Err(ACCESS_DENIED);
    }
    Ok(())
}

/// Mint a restricted (`0x000f_0001`), anonymous `DxgkSharedResource` handle
/// grant pinning the same underlying resource as `owner`, without exposing
/// any name, sync object, or keyed mutex from `owner`.
pub(in crate::misc::win32u) fn realization_grant(
    owner: &Arc<dyn KObject>,
) -> Result<Arc<dyn KObject>> {
    let (shared, access) = resolve_ref(&**owner).ok_or(TYPE_MISMATCH)?;
    let resource = shared.resource()?;
    if access & 0x000f_0000 != 0x000f_0000 {
        return Err(ACCESS_DENIED);
    }
    let target = Arc::new(Shared {
        resource: Some(Arc::clone(resource)),
        sync: None,
        mutex: None,
        name: None,
        open: AtomicUsize::new(0),
        grants: AtomicUsize::new(0),
        access: REALIZATION_ACCESS,
    });
    Ok(ResourceGrant::new(target, REALIZATION_ACCESS))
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
        grants: AtomicUsize::new(0),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use crate::kernel32::threads::{CloseHandle, DuplicateHandle};
    use crate::misc::win32u::UnicodeString;
    use crate::ntdll::{NtCompareObjects, NtDuplicateObject, NtQueryObject};
    use crate::teb;
    use crate::types::{err, FALSE, TRUE};
    use std::ptr::{null, null_mut};

    const DUPLICATE_SAME_ACCESS: u32 = 2;
    const NOT_SAME_OBJECT: NTSTATUS = 0xc000_01acu32 as i32;

    #[repr(align(4096))]
    struct AlignedPage([u8; 4096]);

    unsafe fn open_device() -> Option<(u32, u32, u64)> {
        let luid = dxgi::adapter_luid();
        if luid == 0 {
            return None;
        }
        let mut ad_pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        assert_eq!(adapter::open_from_luid(ad_pkt.as_mut_ptr().cast()), STATUS_SUCCESS);
        let ad = ad_pkt[2];
        let mut dev_buf = [0u8; 64];
        write(dev_buf.as_mut_ptr(), 0, ad);
        assert_eq!(NtGdiDdDDICreateDevice(dev_buf.as_mut_ptr()), STATUS_SUCCESS);
        let dev = read::<u32>(dev_buf.as_ptr(), 12);
        Some((ad, dev, luid))
    }

    unsafe fn make_resource(dev: u32, page: *mut u8) -> u32 {
        let standard = [1u64, 4096u64, 0u64];
        let mut info = [0u8; 96];
        write(info.as_mut_ptr(), 8, page);
        let mut desc = [0u8; 72];
        write(desc.as_mut_ptr(), 0, dev);
        write(desc.as_mut_ptr(), 32, standard.as_ptr());
        write(desc.as_mut_ptr(), 44, 1u32);
        write(desc.as_mut_ptr(), 48, info.as_mut_ptr());
        write(desc.as_mut_ptr(), 56, 0x10063u32);
        assert_eq!(NtGdiDdDDICreateAllocation2(desc.as_mut_ptr()), STATUS_SUCCESS);
        read::<u32>(desc.as_ptr(), 4)
    }

    unsafe fn make_sync(dev: u32) -> u32 {
        let mut desc = [0u8; 96];
        write(desc.as_mut_ptr(), 0, dev);
        write(desc.as_mut_ptr(), 8, 5u32);
        write(desc.as_mut_ptr(), 12, 3u32);
        assert_eq!(NtGdiDdDDICreateSynchronizationObject2(desc.as_mut_ptr()), STATUS_SUCCESS);
        read::<u32>(desc.as_ptr(), 88)
    }

    unsafe fn query_basic(h: HANDLE) -> (u32, u32, u32) {
        let mut buf = [0u8; 56];
        let mut ret = 0u32;
        assert_eq!(NtQueryObject(h, 0, buf.as_mut_ptr(), 56, &mut ret), STATUS_SUCCESS);
        assert_eq!(ret, 56);
        (
            read::<u32>(buf.as_ptr(), 4),
            read::<u32>(buf.as_ptr(), 8),
            read::<u32>(buf.as_ptr(), 12),
        )
    }

    unsafe fn query_name_len(h: HANDLE) -> u16 {
        let mut buf = [0u8; 256];
        let mut ret = 0u32;
        assert_eq!(
            NtQueryObject(h, 1, buf.as_mut_ptr(), buf.len() as u32, &mut ret),
            STATUS_SUCCESS
        );
        read::<u16>(buf.as_ptr(), 0)
    }

    unsafe fn query_type_info(h: HANDLE) -> (String, u32, [u32; 4], u32) {
        let mut buf = [0u8; 256];
        let mut ret = 0u32;
        assert_eq!(
            NtQueryObject(h, 2, buf.as_mut_ptr(), buf.len() as u32, &mut ret),
            STATUS_SUCCESS
        );
        let len = read::<u16>(buf.as_ptr(), 0) as usize / 2;
        let ptr = read::<*const u16>(buf.as_ptr(), 8);
        let wide = std::slice::from_raw_parts(ptr, len);
        let name = String::from_utf16_lossy(wide);
        let invalid_attrs = read::<u32>(buf.as_ptr(), 64);
        let mapping = read::<[u32; 4]>(buf.as_ptr(), 68);
        let valid_access = read::<u32>(buf.as_ptr(), 84);
        (name, invalid_attrs, mapping, valid_access)
    }

    #[test]
    fn realization_grant_narrowing_basic_type_info_and_resource_identity() {
        unsafe {
            let Some((ad, dev, luid)) = open_device() else {
                return;
            };
            let mut page1 = AlignedPage([0u8; 4096]);
            let mut page2 = AlignedPage([0u8; 4096]);
            let res1 = make_resource(dev, page1.0.as_mut_ptr());
            let res2 = make_resource(dev, page2.0.as_mut_ptr());
            let sync_tok = make_sync(dev);

            let mut utf16: Vec<u16> = r"\BaseNamedObjects\Win32uRealizationGrantTest"
                .encode_utf16()
                .collect();
            let byte_len = (utf16.len() * 2) as u16;
            let uname = UnicodeString {
                length: byte_len,
                maximum_length: byte_len,
                _pad: 0,
                buffer: utf16.as_mut_ptr(),
            };
            let attrs = ObjectAttributes {
                length: 48,
                _pad: 0,
                root: 0,
                name: &uname,
                attributes: 0x40,
                _pad2: 0,
                security: null(),
                qos: null(),
            };

            let mut h_named: HANDLE = null_mut();
            let mut h_res2: HANDLE = null_mut();
            let mut h_sync: HANDLE = null_mut();
            assert_eq!(NtGdiDdDDIShareObjects(1, &res1, &attrs, 1, &mut h_named), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIShareObjects(1, &res2, null(), 0x000f_0000, &mut h_res2), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIShareObjects(1, &sync_tok, null(), 0x001f_0000, &mut h_sync), STATUS_SUCCESS);

            // Named resource keeps its name and reports DxgkSharedResource ObjectTypeInformation.
            assert_eq!(query_name_len(h_named), byte_len);
            assert_eq!(
                query_type_info(h_named),
                (RESOURCE_TYPE_NAME.to_owned(), 0x100, RESOURCE_MAPPING, RESOURCE_VALID_ACCESS)
            );
            // Sync-only handles stay DxgkSharedSyncObject and are rejected by realization_grant.
            let sync_obj = handles::get(h_sync).unwrap();
            assert_eq!(realization_grant(&sync_obj).err(), Some(TYPE_MISMATCH));
            assert_eq!(query_type_info(h_sync).0, "DxgkSharedSyncObject");

            // Mint anonymous realization grant for the same underlying resource.
            let owner = composition_resource(h_named).unwrap();
            let grant = realization_grant(&owner).unwrap();
            let h_real = handles::insert(grant);
            assert_eq!(query_name_len(h_real), 0);
            assert_eq!(
                query_type_info(h_real),
                (RESOURCE_TYPE_NAME.to_owned(), 0x100, RESOURCE_MAPPING, RESOURCE_VALID_ACCESS)
            );
            assert_eq!(query_basic(h_real), (REALIZATION_ACCESS, 1, 2));

            // NtCompareObjects identifies the underlying KMT resource across shares and grants.
            assert_eq!(NtCompareObjects(h_named, h_real), STATUS_SUCCESS);
            assert_eq!(NtCompareObjects(h_real, h_res2), NOT_SAME_OBJECT);
            assert_eq!(NtCompareObjects(h_real, h_sync), NOT_SAME_OBJECT);

            let h_real2 = handles::insert(realization_grant(&owner).unwrap());
            assert_eq!(NtCompareObjects(h_real, h_real2), STATUS_SUCCESS);
            assert_eq!(CloseHandle(h_real2), TRUE);

            // Explicit DuplicateHandle narrowing via generic and explicit masks updates counts.
            let mut h_read: HANDLE = null_mut();
            assert_eq!(
                DuplicateHandle(CURRENT_PROCESS, h_real, CURRENT_PROCESS, &mut h_read, 0x8000_0000, FALSE, 0),
                TRUE
            );
            assert_eq!(query_basic(h_read), (0x0002_0000, 2, 3));
            assert_eq!(query_basic(h_real), (REALIZATION_ACCESS, 2, 3));
            assert_eq!(NtCompareObjects(h_real, h_read), STATUS_SUCCESS);
            assert_eq!(NtCompareObjects(h_named, h_read), STATUS_SUCCESS);

            // Narrowed 0x20000 handle can still query KMT resource info, but cannot bind/flip.
            let mut qpkt = [0u8; 40];
            write(qpkt.as_mut_ptr(), 0, dev);
            write(qpkt.as_mut_ptr(), 8, h_read);
            assert_eq!(NtGdiDdDDIQueryResourceInfoFromNtHandle(qpkt.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(composition_resource(h_read).err(), Some(ACCESS_DENIED));
            assert_eq!(check_flip_resource(&*handles::get(h_read).unwrap(), luid), Err(ACCESS_DENIED));
            assert_eq!(realization_grant(&handles::get(h_read).unwrap()).err(), Some(ACCESS_DENIED));

            let mut h_write: HANDLE = null_mut();
            assert_eq!(
                DuplicateHandle(CURRENT_PROCESS, h_real, CURRENT_PROCESS, &mut h_write, 0x4000_0000, FALSE, 0),
                TRUE
            );
            assert_eq!(query_basic(h_write), (0x0002_0001, 3, 4));

            let mut h_same: HANDLE = null_mut();
            assert_eq!(
                DuplicateHandle(CURRENT_PROCESS, h_real, CURRENT_PROCESS, &mut h_same, 0, FALSE, DUPLICATE_SAME_ACCESS),
                TRUE
            );
            assert_eq!(query_basic(h_same), (REALIZATION_ACCESS, 4, 5));

            let mut h_zero: HANDLE = null_mut();
            assert_eq!(
                DuplicateHandle(CURRENT_PROCESS, h_real, CURRENT_PROCESS, &mut h_zero, 0, FALSE, 0),
                TRUE
            );
            assert_eq!(query_basic(h_zero), (0, 5, 6));
            write(qpkt.as_mut_ptr(), 8, h_zero);
            assert_eq!(NtGdiDdDDIQueryResourceInfoFromNtHandle(qpkt.as_mut_ptr()), ACCESS_DENIED);

            // MAXIMUM_ALLOWED preserves narrowed access without escalating.
            let mut h_read_max: HANDLE = null_mut();
            assert_eq!(
                DuplicateHandle(CURRENT_PROCESS, h_read, CURRENT_PROCESS, &mut h_read_max, MAXIMUM_ALLOWED, FALSE, 0),
                TRUE
            );
            assert_eq!(query_basic(h_read_max), (0x0002_0000, 6, 7));

            // No escalation from narrowed grants or beyond DxgkSharedResource ValidAccessMask.
            for (src, desired) in [
                (h_read, REALIZATION_ACCESS),
                (h_read, 0x4000_0000),
                (h_read, 0x1000_0000),
                (h_read, 0x000f_0000),
                (h_zero, 0x0002_0000),
                (h_real, 0x0010_0000),
                (h_real, 0x0000_0002),
            ] {
                let mut denied = h_real;
                assert_eq!(
                    DuplicateHandle(CURRENT_PROCESS, src, CURRENT_PROCESS, &mut denied, desired, FALSE, 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
                assert_eq!(
                    NtDuplicateObject(CURRENT_PROCESS, src, CURRENT_PROCESS, &mut denied, desired, 0, 0),
                    ACCESS_DENIED
                );
                assert!(denied.is_null());
            }

            // Closing the named resource unregisters its name even while realization grants remain open.
            assert_eq!(CloseHandle(h_named), TRUE);
            let mut open_pkt = [0u8; 24];
            write(open_pkt.as_mut_ptr(), 0, 1u32);
            write(open_pkt.as_mut_ptr(), 8, std::ptr::addr_of!(attrs));
            assert_eq!(NtGdiDdDDIOpenNtHandleFromName(open_pkt.as_mut_ptr()), NAME_NOT_FOUND);

            // Closing sibling handles drops HandleCount/PointerCount back to (1, 2).
            for h in [h_real, h_write, h_same, h_zero, h_read_max] {
                assert_eq!(CloseHandle(h), TRUE);
            }
            assert_eq!(query_basic(h_read), (0x0002_0000, 1, 2));
            assert_eq!(CloseHandle(h_read), TRUE);

            // A 0x000f_0000 narrowed grant can bind via composition_resource and counts that kernel ref.
            let h_std_src = handles::insert(realization_grant(&owner).unwrap());
            let mut h_std: HANDLE = null_mut();
            assert_eq!(
                DuplicateHandle(CURRENT_PROCESS, h_std_src, CURRENT_PROCESS, &mut h_std, 0x000f_0000, FALSE, 0),
                TRUE
            );
            assert_eq!(CloseHandle(h_std_src), TRUE);
            assert_eq!(query_basic(h_std), (0x000f_0000, 1, 2));
            let pinned = composition_resource(h_std).unwrap();
            assert_eq!(query_basic(h_std), (0x000f_0000, 1, 3));
            drop(pinned);
            assert_eq!(query_basic(h_std), (0x000f_0000, 1, 2));
            assert_eq!(CloseHandle(h_std), TRUE);

            // Sync-only handle duplication and open remain intact.
            let mut h_sync_dup: HANDLE = null_mut();
            assert_eq!(
                DuplicateHandle(CURRENT_PROCESS, h_sync, CURRENT_PROCESS, &mut h_sync_dup, 0, FALSE, DUPLICATE_SAME_ACCESS),
                TRUE
            );
            assert_eq!(NtCompareObjects(h_sync, h_sync_dup), STATUS_SUCCESS);
            let mut spkt = [0u8; 16];
            write(spkt.as_mut_ptr(), 0, h_sync_dup);
            assert_eq!(NtGdiDdDDIOpenSyncObjectFromNtHandle(spkt.as_mut_ptr()), STATUS_SUCCESS);
            let opened_sync = read::<u32>(spkt.as_ptr(), 8);
            assert_eq!(
                NtGdiDdDDIDestroySynchronizationObject(std::ptr::addr_of!(opened_sync).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(CloseHandle(h_sync_dup), TRUE);
            assert_eq!(CloseHandle(h_sync), TRUE);
            assert_eq!(CloseHandle(h_res2), TRUE);
            drop(owner);

            for r in [res1, res2] {
                let mut dpkt = [0u8; 24];
                write(dpkt.as_mut_ptr(), 0, [dev, r]);
                assert_eq!(NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            }
            assert_eq!(
                NtGdiDdDDIDestroySynchronizationObject(std::ptr::addr_of!(sync_tok).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiDdDDIDestroyDevice(std::ptr::addr_of!(dev).cast()), STATUS_SUCCESS);
            assert_eq!(adapter::NtGdiDdDDICloseAdapter(std::ptr::addr_of!(ad).cast()), STATUS_SUCCESS);
        }
    }
}
