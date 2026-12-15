//! Single guest-console WNF state produced by DxgkSetStereoEnabled.
//! The configuration preference does not imply stereo hardware support.
use super::{
    STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL,
    STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SUCCESS,
};
use crate::kernel32::guest::{self, OutputBatch};
use crate::types::NTSTATUS;
use std::sync::atomic::{AtomicU64, Ordering};

// dxgkrnl 26100.863 RVA bf040. Keep stamp and value in one snapshot.
const DX_STEREO_CONFIG: u64 = 0x41c6_1629_a3bc_0c75;
static STEREO: AtomicU64 = AtomicU64::new(0);

pub(crate) fn set_stereo(enabled: bool) {
    let _ = STEREO.fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
        let stamp = (old as u32).wrapping_add(1).max(1);
        Some(u64::from(stamp) | (u64::from(enabled) << 32))
    });
}

pub unsafe extern "win64" fn NtQueryWnfStateData(
    name: *const u64,
    type_id: *const u8,
    scope: *const u8,
    stamp: *mut u32,
    buffer: *mut u8,
    length: *mut u32,
) -> NTSTATUS {
    let Ok(name) = guest::read(name.cast()).map(u64::from_le_bytes) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let decoded = name ^ 0x41c6_4e6d_a3bc_0074;
    let data_scope = (decoded >> 6) & 15;
    if decoded & 15 != 1 || data_scope > 5
        || (decoded & 0x400 != 0 && !matches!(data_scope, 0 | 2 | 4))
    {
        return STATUS_INVALID_PARAMETER;
    }
    // The stereo state is untyped. Probe a supplied GUID, but there is no
    // registered GUID to compare it with (ntoskrnl 8c2e29, 9bb975).
    if !type_id.is_null() && guest::read::<16>(type_id).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let Some(change) = OutputBatch::capture([(stamp as usize, 4)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let Some(count) = OutputBatch::capture([(length as usize, 4)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let Some(capacity) = count.read_count(0) else {
        return STATUS_ACCESS_VIOLATION;
    };
    // ntoskrnl 26100 8c2920 probes the entire caller-supplied range,
    // even for names with no data and for undersized buffers.
    if capacity != 0 && !guest::writable(buffer, capacity as usize) {
        return STATUS_ACCESS_VIOLATION;
    }
    if matches!(data_scope, 0 | 4 | 5) && !scope.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if name != DX_STEREO_CONFIG {
        return STATUS_OBJECT_NAME_NOT_FOUND;
    }
    let snapshot = STEREO.load(Ordering::Acquire);
    let serial = (snapshot as u32).to_le_bytes();
    let required = if snapshot == 0 { 0u32 } else { 4 };
    let needed = required.to_le_bytes();
    if required == 0 || capacity < required {
        return if OutputBatch::publish_ordered([change, count], [&serial, &needed]) {
            if required == 0 { STATUS_SUCCESS } else { STATUS_BUFFER_TOO_SMALL }
        } else {
            STATUS_ACCESS_VIOLATION
        };
    }
    let value = ((snapshot >> 32) as u32).to_le_bytes();
    // ExpWnfReadStateData (8c2774..8c2795): stamp, size, then payload.
    let Some(data) = OutputBatch::capture([(buffer as usize, 4)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if OutputBatch::publish_ordered([change, count, data], [&serial, &needed, &value]) {
        STATUS_SUCCESS
    } else {
        STATUS_ACCESS_VIOLATION
    }
}

// ntdll 26100 a8ad0: StateName is passed by value. The callback can
// publish a newer value; its input must remain the original snapshot.
pub unsafe extern "win64" fn RtlQueryWnfStateData(
    change_stamp: *mut u32,
    name: u64,
    callback: *const std::ffi::c_void,
    context: *mut std::ffi::c_void,
    type_id: *const std::ffi::c_void,
) -> NTSTATUS {
    use crate::kernel32::{memory::callback_generation, threadpool::valid_callback};
    let cb = callback as usize;
    let generation = callback_generation(cb);
    let Some(payload) = crate::heap::ProcessView::new(4) else {
        return STATUS_NO_MEMORY;
    };
    let mut stamp = 0;
    let mut length = 4;
    let status = NtQueryWnfStateData(
        &name, type_id.cast(), std::ptr::null(), &mut stamp, payload.as_ptr().cast(), &mut length,
    );
    if status < 0 {
        return status;
    }
    if !valid_callback(cb) || callback_generation(cb) != generation
        || guest::write(change_stamp, &stamp.to_le_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    crate::call_guest8(
        cb, name, stamp as u64, type_id as u64, context as u64, payload.as_ptr() as u64,
        length as u64, 0, 0,
    ) as NTSTATUS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn stereo_query_uses_original_capacity_and_retail_store_order() {
        unsafe {
            let mut stamp = 77;
            let mut size = 4u32;
            set_stereo(true);
            let alias = std::ptr::addr_of_mut!(size).cast();
            assert_eq!(
                NtQueryWnfStateData(&DX_STEREO_CONFIG, null(), null(), &mut stamp, alias, &mut size),
                STATUS_SUCCESS
            );
            assert_ne!(stamp, 0);
            assert_eq!(size, 1);
            let both = std::ptr::addr_of_mut!(size);
            assert_eq!(
                NtQueryWnfStateData(&DX_STEREO_CONFIG, null(), null(), both, alias, both),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(size, 4);
            let mut value = 0u32;
            assert_eq!(
                NtQueryWnfStateData(&DX_STEREO_CONFIG, null(), null(), &mut stamp,
                    std::ptr::addr_of_mut!(value).cast(), &mut size),
                STATUS_SUCCESS
            );
            assert_eq!((size, value), (4, 1));
        }
    }
}
