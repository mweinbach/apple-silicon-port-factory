//! Win10 19041.1526 win32kbase: material table (5e460, ad010), Store
//! (5fdb4), Set (5fcc0, 1cf6ec), Get (5cd40), desktop ID (5d047).
//! Retired in 26100. Only the process-local interactive desktop is shared.

use super::share286::{reader_handle, resolve_shared_handle, SharedResourceObject};
use crate::handles;
use crate::heap::OutputSpan;
use crate::kernel32::memory;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};
use crate::user32::misc::station::input_desktop_id;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

const NOT_FOUND: NTSTATUS = 0xc000_0225u32 as i32;
const MAX_PROPERTIES: usize = 256;
type Table = HashMap<(u64, u64), Arc<SharedResourceObject>>;
static MATERIALS: LazyLock<Mutex<Table>> = LazyLock::new(Default::default);

pub unsafe extern "win64" fn NtDCompositionSetMaterialProperty(
    desktop: u64,
    property: u64,
    resource: HANDLE,
) -> NTSTATUS {
    let mut granted = 0;
    let name = crate::strings::to_wide_z("shellExperienceComposer");
    if crate::misc::sechost::CapabilityCheck(std::ptr::null_mut(), name.as_ptr(), &mut granted) < 0
        || granted == 0
    {
        return STATUS_ACCESS_DENIED;
    }
    if input_desktop_id() != Some(desktop) {
        return STATUS_NOT_SUPPORTED;
    }
    let key = (desktop, property);
    if resource.is_null() {
        crate::thread::defer_lock(&MATERIALS).remove(&key);
        return STATUS_SUCCESS;
    }
    let obj = match resolve_shared_handle(resource) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let mut table = crate::thread::defer_lock(&MATERIALS);
    if !table.contains_key(&key) && (table.len() >= MAX_PROPERTIES || table.try_reserve(1).is_err())
    {
        return STATUS_NO_MEMORY;
    }
    table.insert(key, obj);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtDCompositionGetMaterialProperty(
    property: u64,
    output: *mut HANDLE,
) -> NTSTATUS {
    let Some(desktop) = input_desktop_id() else {
        return STATUS_NOT_SUPPORTED;
    };
    // Pin the selected generation before dropping the table lock. Clearing
    // or replacing a property never revokes handles already returned.
    let selected = crate::thread::defer_lock(&MATERIALS)
        .get(&(desktop, property))
        .cloned();
    let Some(obj) = selected else {
        return NOT_FOUND;
    };
    let Some(out) = OutputSpan::capture(output as usize, 8, |a, n| {
        a != 0 && memory::inaccessible(a, n, true).is_none()
    }) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let reader = reader_handle(obj);
    let handle = handles::insert(reader.clone());
    if handle.is_null() {
        return STATUS_NO_MEMORY;
    }
    if !out.publish(None, || output.write_unaligned(handle)) {
        handles::close_owned(handle, &*reader);
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::super::share286::{
        Binding, NtDCompositionCreateSharedResourceHandle, MIL_RESOURCE_TYPE_VISUAL,
    };
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn material_owns_resource_and_grants_only_read_access() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let desktop = input_desktop_id().unwrap();
            let key = 0x100000001;
            let get = NtDCompositionGetMaterialProperty;
            let set = NtDCompositionSetMaterialProperty;
            let mut h = null_mut();
            let ty = MIL_RESOURCE_TYPE_VISUAL;
            assert_eq!(NtDCompositionCreateSharedResourceHandle(ty, &mut h), 0);
            let weak = Arc::downgrade(&resolve_shared_handle(h).unwrap());
            assert_eq!(set(desktop ^ 1, key, h), STATUS_NOT_SUPPORTED);
            assert_eq!(get(key, null_mut()), NOT_FOUND);
            assert_eq!(set(desktop, key, h), 0);
            assert!(handles::close(h));
            assert_eq!(set(desktop, key, h), crate::ntdll::STATUS_INVALID_HANDLE);
            assert_eq!(get(key, null_mut()), STATUS_ACCESS_VIOLATION);
            let mut reader = null_mut();
            assert_eq!(get(key, &mut reader), 0);
            assert_eq!(set(desktop, key, null_mut()), 0);
            assert_eq!(get(key, null_mut()), NOT_FOUND);
            assert_eq!(
                Binding::open(reader, ty, true).err(),
                Some(STATUS_ACCESS_DENIED)
            );
            let binding = Binding::open(reader, ty, false).unwrap();
            assert!(handles::close(reader));
            assert!(Arc::ptr_eq(&binding.obj, &weak.upgrade().unwrap()));
            drop(binding);
            assert!(weak.upgrade().is_none());
        }
    }
}
