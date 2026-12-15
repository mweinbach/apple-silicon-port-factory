//! Single-realization FlipEx bindings, AMD64 dxgkrnl 26100.863.
//! OpenRealizationInfo 1e6b0/4c1d0, OpenDirtyRegion 1f3f0/20ad8.
use super::super::{dconn, kmt};
use super::*;
use crate::kernel32::guest;

const STRIDE: usize = 0x28;

fn with_buffer<T>(
    surface: HANDLE,
    id: u64,
    read: impl FnOnce(&BoundBuffer) -> T,
) -> Result<T, NTSTATUS> {
    let _peer = dconn::connected_peer().ok_or(STATUS_ACCESS_DENIED)?;
    let (key, _owner) = resolve_surface(surface, dcomp::COMPOSITIONOBJECT_READ)?;
    let bindings = lock_bindings();
    // Unlike QueryCompositionSurfaceBinding, zero is not a latest-ID alias.
    let buffer = bindings.get(&key)
        .and_then(|s| s.buffers.iter().find(|b| b.binding_id == id))
        .ok_or(STATUS_NOT_FOUND)?;
    Ok(read(buffer))
}

pub unsafe extern "win64" fn NtOpenCompositionSurfaceRealizationInfo(
    surface: HANDLE,
    binding_id: *const u64,
    count: *mut u32,
    info: *mut u8,
) -> NTSTATUS {
    if binding_id.is_null() || count.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(id) = read_guest_u64(binding_id) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let Some(size) = OutputBatch::capture([(count as usize, 4)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let Some(capacity) = size.read_count(0) else {
        return STATUS_ACCESS_VIOLATION;
    };
    // 1e7d1 uses a 64-bit multiply, so no ULONG count can overflow.
    // 1ea0f allocates larger buffers before the compositor gate. Use
    // the fixed 31-record local budget instead of allocating guest sizes.
    if !info.is_null() && capacity > CSM_MAX_REALIZATIONS {
        return STATUS_NO_MEMORY;
    }
    let (kind, metadata, resource) = match with_buffer(surface, id, |b| {
        (b.realization_type, b.metadata, b.resource.clone())
    }) {
        Ok(snapshot) => snapshot,
        Err(status) => return status,
    };
    let one = 1u32.to_le_bytes();
    if capacity == 0 || info.is_null() {
        return if size.publish([&one]) { STATUS_SUCCESS } else { STATUS_ACCESS_VIOLATION };
    }
    let len = capacity as usize * STRIDE;
    let Some(output) = OutputBatch::capture_after(
        Some(size), [(count as usize, 4), (info as usize, len)],
    ) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let mut records = [0u8; CSM_MAX_REALIZATIONS as usize * STRIDE];
    records[..4].copy_from_slice(&kind.to_le_bytes());
    records[16..STRIDE].copy_from_slice(&metadata);
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let grant = match kmt::realization_grant(&resource) {
        Ok(grant) => grant,
        Err(status) => return status,
    };
    let handle = handles::insert(grant.clone());
    records[8..16].copy_from_slice(&(handle as usize).to_le_bytes());
    if !output.publish([&one, &records[..len]]) {
        handles::close_owned(handle, &*grant);
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtOpenCompositionSurfaceDirtyRegion(
    surface: HANDLE,
    binding_id: *const u64,
    info: *const u8,
    region: *mut u8,
) -> NTSTATUS {
    if region.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(output) = OutputBatch::capture([(region as usize, 0xa4)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let mut bytes = [0u8; 0xa4];
    let result = (|| {
        if binding_id.is_null() || info.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let id = read_guest_u64(binding_id)?;
        let record = guest::read::<STRIDE>(info).map_err(|_| STATUS_ACCESS_VIOLATION)?;
        let count = with_buffer(surface, id, |b| b.realization_count)?;
        if read_u32_le(&record, 4) >= count {
            return Err(STATUS_NOT_FOUND);
        }
        // CFlipExBuffer::Initialize (1d80b) starts with a full lifetime
        // region. Open copies it; there is no token update in this model.
        bytes[0xa0..].copy_from_slice(&u32::MAX.to_le_bytes());
        Ok(STATUS_SUCCESS)
    })();
    if !output.publish([&bytes]) {
        return STATUS_ACCESS_VIOLATION;
    }
    result.unwrap_or_else(|status| status)
}

#[cfg(test)]
mod tests;
