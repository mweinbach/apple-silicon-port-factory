//! Guest-local WDDM device, allocation and synchronization handles.
//! Based on Wine 12.0-rc2 include/{d3dukmdt,ddk/d3dkmthk}.h and
//! dlls/win32u/{d3dkmt,tests/d3dkmt}.c (Henri Verbeet 2016, Zhiyi Zhang
//! 2019, Rémi Bernon 2024 for CodeWeavers). LGPL-2.1-or-later, see
//! LICENSE-LGPL-2.1. Additional packet layouts follow Microsoft WDK
//! shared/d3dkmthk.h. No WDDM driver submission or host object handles.
//!
//! Keep device lifetimes, unique local tokens and guest-global aliases
//! separate from NT handles. Destruction also releases VidPN ownership.
//! The DXGI output registry never takes the KMT lock.

use super::{adapter, STATUS_SUCCESS};
use crate::dxgi::adapter as dxgi;
use crate::types::{HANDLE, NTSTATUS};
use crate::user32::guest;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

pub(super) mod allocation;
pub(super) mod context;
mod display;
pub(crate) mod dupl384;
pub(crate) mod vblank675;
mod dx_bitmap344;
pub use dx_bitmap344::*;
mod kmt_device;
mod removal272;
mod feature272;
mod properties320;
pub use properties320::{NtDxgkGetProperties, NtDxgkSetProperties};
pub use feature272::NtDxgkIsFeatureEnabled;
mod schedule269;
mod redirect472;
pub use redirect472::NtGdiDdDDIPresentRedirected;
mod children485;
pub use children485::{NtGdiDdDDIDDisplayEnum, NtGdiDdDDIPollDisplayChildren};
pub(crate) mod dispmgr496;
pub use dispmgr496::NtGdiDdDDIDispMgrCreate;
pub use removal272::NtGdiDdDDISetProcessDeviceRemovalSupport;
pub use schedule269::{NtDxgkSubmitPresentBltToHwQueue, NtDxgkSubmitPresentToHwQueue};
pub(super) mod hwqueue;
mod paging;
mod share;
pub(super) mod sync;
pub(super) mod va;
pub use allocation::*;
pub use context::*;
pub use display::*;
pub use kmt_device::*;
pub use hwqueue::*;
pub use paging::*;
pub use share::*;
pub use sync::*;

pub(super) const INVALID: NTSTATUS = 0xc000_000du32 as i32;
pub(super) const INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as i32;
pub(super) const ACCESS_DENIED: NTSTATUS = 0xc000_0022u32 as i32;
pub(super) const NO_MEMORY: NTSTATUS = 0xc000_0017u32 as i32;
pub(super) const UNSUPPORTED: NTSTATUS = 0xc000_00bbu32 as i32;
pub(super) const REMOVED: NTSTATUS = 0xc000_02b6u32 as i32;
const INVALID_SOURCE: NTSTATUS = 0xc01e_0304u32 as i32;
const DEFAULT_LIMIT: u32 = 3;
pub(super) type Result<T = ()> = std::result::Result<T, NTSTATUS>;

pub(super) fn status(result: Result) -> NTSTATUS {
    result.err().unwrap_or(STATUS_SUCCESS)
}

pub(super) fn unsupported(operation: &str) -> NTSTATUS {
    log::warn!("win32u: unsupported D3DKMT {operation}");
    UNSUPPORTED
}

/// Packet access checks always precede changes to a handle table. Some
/// calls have a read-only input packet and write through separate pointers.
pub(super) unsafe fn packet(ptr: *const u8, size: usize, write: bool) -> Result {
    if !guest::valid(ptr as usize, size, false)
        || (write && !guest::valid(ptr as usize, size, true))
    {
        return Err(INVALID);
    }
    Ok(())
}

pub(super) unsafe fn read<T: Copy>(p: *const u8, offset: usize) -> T {
    p.add(offset).cast::<T>().read_unaligned()
}
pub(super) unsafe fn write<T>(p: *mut u8, offset: usize, value: T) {
    p.add(offset).cast::<T>().write_unaligned(value);
}

fn overlaps(a: *const u8, a_len: usize, b: *const u8, b_len: usize) -> bool {
    a_len != 0
        && b_len != 0
        && (a as usize) < (b as usize).saturating_add(b_len)
        && (b as usize) < (a as usize).saturating_add(a_len)
}

pub(super) struct Device {
    pub(super) luid: u64,
    present_limit: u32,
    stopped: bool,
}

#[derive(Default)]
pub(super) struct Registry {
    next: u32,
    devices: HashMap<u32, Device>,
    pub(super) contexts: HashMap<u32, context::Context>,
    hw_contexts: HashMap<u32, hwqueue::HwContext>,
    pub(super) hw_queues: HashMap<u32, hwqueue::HwQueue>,
    ramps: HashMap<u32, display::Ramp>,
    primaries: HashMap<u32, display::Primary>,
    primary_locks: HashMap<u32, u32>,
    process_priority: Option<u32>,
    resources: HashMap<u32, allocation::LocalResource>,
    pub(super) allocations: HashMap<u32, allocation::Allocation>,
    pub(super) offer_uniqueness: u64,
    stats: [allocation::Count; 4], // created, destroyed, opened, closed
    pub(super) sync: sync::Table,
    paging: HashMap<u32, paging::Queue>,
    pub(super) va: va::Space,
    removal_support: removal272::DeviceRemovalSupport,
    created_device: bool,
}

impl Registry {
    fn token(&mut self) -> Result<u32> {
        // Adapter and keyed mutex handles already use tags 01 and 10.
        // A token is never reissued, even after the last handle closes.
        if self.next >= 1 << 24 {
            return Err(NO_MEMORY);
        }
        let token = 0xc000_0000 | (self.next << 6);
        self.next += 1;
        Ok(token)
    }

    pub(super) fn device(&self, handle: u32) -> Result<&Device> {
        let dev = self.devices.get(&handle).ok_or(INVALID)?;
        if dev.stopped || dev.luid != dxgi::adapter_luid() {
            return Err(REMOVED);
        }
        Ok(dev)
    }
}

pub(super) fn registry() -> MutexGuard<'static, Registry> {
    static TABLE: OnceLock<Mutex<Registry>> = OnceLock::new();
    TABLE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn has_device_for_luid(luid: u64) -> bool {
    registry().devices.values().any(|device| device.luid == luid)
}

unsafe fn create_device(p: *mut u8) -> Result {
    // CREATEDEVICE starts with a union containing a pointer, so Flags is
    // at byte 8 even when the caller only populated the 32-bit hAdapter.
    packet(p, 64, true)?;
    let luid = adapter::current_luid(read(p, 0))?;
    let flags = read::<u32>(p, 8);
    if flags & !7 != 0 {
        return Err(INVALID);
    }
    if flags != 0 {
        return Err(unsupported(
            "legacy device, requested v-sync or GPU timeout override",
        ));
    }
    let mut table = registry();
    table.devices.try_reserve(1).map_err(|_| NO_MEMORY)?;
    let handle = table.token()?;
    table.created_device = true;
    table.devices.insert(
        handle,
        Device {
            luid,
            present_limit: DEFAULT_LIMIT,
            stopped: false,
        },
    );
    write(p, 12, handle);
    // Non-legacy devices use a per-context command buffer. Leave padding
    // alone and return the documented empty pointer/count pairs.
    for offset in [16, 32, 48] {
        write(p, offset, 0u64);
        write(p, offset + 8, 0u32);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICreateDevice(p: *mut u8) -> NTSTATUS {
    status(create_device(p))
}

pub unsafe extern "win64" fn NtGdiDdDDIDestroyDevice(p: *const u8) -> NTSTATUS {
    if packet(p, 4, false).is_err() {
        return INVALID;
    }
    let device = read::<u32>(p, 0);
    let mut table = registry();
    if table.devices.remove(&device).is_none() {
        return INVALID;
    }
    table.sync.remove_device(device);
    table.va.remove_device(device);
    table.paging.retain(|_, q| q.device != device);
    table.remove_contexts(device);
    table.remove_hw_contexts(device);
    table.remove_allocations(device);
    table.release_outputs(device);
    status(dxgi::update_kmt_owners(device, &[]))
}

unsafe fn set_owners(p: *const u8) -> Result {
    let bytes = crate::kernel32::guest::read::<32>(p).map_err(|_| INVALID)?;
    let p = bytes.as_ptr();
    let device = read::<u32>(p, 0);
    let modes = read::<*const u32>(p, 8);
    let sources = read::<*const u32>(p, 16);
    let count = read::<u32>(p, 24) as usize;
    let monitors = crate::macos::display::monitors();
    if count == 0 {
        if !modes.is_null() || !sources.is_null() {
            return Err(INVALID);
        }
    } else if count > monitors.len() || modes.is_null() || sources.is_null() {
        return Err(INVALID);
    }
    let mut updates = Vec::with_capacity(count);
    for i in 0..count {
        let get = |ptr: *const u32| {
            crate::kernel32::guest::read(ptr.wrapping_add(i).cast())
                .map(u32::from_le_bytes).map_err(|_| INVALID)
        };
        let source = get(sources)? as usize;
        let id = monitors.get(source).ok_or(INVALID_SOURCE)?.id;
        if updates.iter().any(|&(monitor, _)| monitor == id) {
            return Err(INVALID);
        }
        updates.push((id, get(modes)?));
    }
    let mut table = registry();
    let luid = table.device(device)?.luid;
    kmt_device::update_owners(luid, device, &updates)?;
    table
        .ramps
        .retain(|&id, ramp| dxgi::kmt_exclusive_owner(id, ramp.owner));
    table
        .primaries
        .retain(|&id, primary| dxgi::kmt_exclusive_owner(id, primary.owner));
    drop(table);
    for (monitor, mode) in updates {
        if mode == 2 {
            dupl384::teardown_monitor(monitor);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDISetVidPnSourceOwner(p: *const u8) -> NTSTATUS {
    status(set_owners(p))
}

// dxgkrnl 26100.863 RVA 1c47f0: the connected local console writes
// a normalized DWORD to WNF_DX_STEREO_CONFIG, without a mode switch.
pub unsafe extern "win64" fn NtGdiDdDDISetStereoEnabled(enable: crate::types::BOOL) -> NTSTATUS {
    crate::ntdll::wnf682::set_stereo(enable != 0);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtGdiDdDDISetQueuedLimit(p: *mut u8) -> NTSTATUS {
    if packet(p, 12, false).is_err() {
        return INVALID;
    }
    let [device, kind] = read::<[u32; 2]>(p, 0);
    let mut table = registry();
    if let Err(error) = table.device(device) {
        return error;
    }
    let Some(dev) = table.devices.get_mut(&device) else {
        return INVALID;
    };
    // D3DKMT_SETQUEUEDLIMIT resets the per-device present limit on zero.
    // The current guest KMT path does not queue asynchronous presents.
    match kind {
        1 => {
            let limit = read::<u32>(p, 8);
            dev.present_limit = if limit == 0 { DEFAULT_LIMIT } else { limit };
        }
        2 if guest::valid(p as usize, 12, true) => write(p, 8, dev.present_limit),
        _ => return INVALID,
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtGdiDdDDIGetDeviceState(p: *mut u8) -> NTSTATUS {
    if packet(p, 12, true).is_err() {
        return INVALID;
    }
    let [handle, kind] = read::<[u32; 2]>(p, 0);
    let table = registry();
    let Some(device) = table.devices.get(&handle) else {
        return INVALID;
    };
    let removed = device.luid != dxgi::adapter_luid();
    match kind {
        // D3DKMT_DEVICEEXECUTION_ACTIVE / STOPPED
        1 => write(
            p,
            8,
            if removed || device.stopped {
                4u32
            } else {
                1u32
            },
        ),
        2..=6 => return unsupported("driver present, reset or page fault statistics"),
        _ => return INVALID,
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtGdiDdDDIMarkDeviceAsError(p: *const u8) -> NTSTATUS {
    if packet(p, 8, false).is_err() {
        return INVALID;
    }
    let [handle, reason] = read::<[u32; 2]>(p, 0);
    if !matches!(reason, 0x8000_0000 | 0x8000_0006) {
        return INVALID;
    }
    let mut table = registry();
    let Some(dev) = table.devices.get_mut(&handle) else {
        return INVALID;
    };
    dev.stopped = true;
    table.sync.remove_device(handle);
    table.va.remove_device(handle);
    table.paging.retain(|_, q| q.device != handle);
    table.remove_contexts(handle);
    table.remove_hw_contexts(handle);
    table.release_outputs(handle);
    status(dxgi::update_kmt_owners(handle, &[]))
}

unsafe fn wait_vblank(p: *const u8, extended: bool) -> Result {
    packet(p, if extended { 16 } else { 12 }, false)?;
    let [adapter, device, source] = read::<[u32; 3]>(p, 0);
    let luid = adapter::current_luid(adapter)?;
    if device != 0 && registry().device(device)?.luid != luid {
        return Err(INVALID);
    }
    if extended {
        match read::<u32>(p, 12) {
            0 => (),
            1..=8 => return Err(unsupported("vblank with a simultaneous object wait")),
            _ => return Err(INVALID),
        }
    }
    let monitors = crate::macos::display::monitors();
    let monitor = monitors.get(source as usize).ok_or(INVALID_SOURCE)?;
    // Same CoreVideo display link and headless phase pacing as IDXGIOutput.
    // Never hold the KMT lock across a display wait.
    dxgi::vblank::wait(monitor.id, monitor.refresh_hz.max(1));
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIWaitForVerticalBlankEvent(p: *const u8) -> NTSTATUS {
    status(wait_vblank(p, false))
}
pub unsafe extern "win64" fn NtGdiDdDDIWaitForVerticalBlankEvent2(p: *const u8) -> NTSTATUS {
    status(wait_vblank(p, true))
}

pub(super) fn current_process(handle: HANDLE) -> Result {
    if handle.is_null() || handle == crate::handles::CURRENT_PROCESS {
        return Ok(());
    }
    // A real process handle here lacks a recorded PROCESS_QUERY_INFORMATION
    // grant. Do not turn a restricted OpenProcess call into a budget query.
    if crate::kernel32::process::is_self(handle)
        || crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(handle).is_some()
    {
        Err(ACCESS_DENIED)
    } else {
        Err(INVALID_HANDLE)
    }
}

unsafe fn video_memory(p: *mut u8) -> Result {
    packet(p, 56, true)?;
    let [adapter, segment] = read::<[u32; 2]>(p, 8);
    if segment > 1 || read::<u32>(p, 48) != 0 {
        return Err(INVALID);
    }
    current_process(read(p, 0))?;
    adapter::current_luid(adapter)?;
    // Apple GPU memory lives in the local UMA segment. This packet has
    // CurrentReservation *before* AvailableForReservation, unlike DXGI.
    let (budget, usage) = if segment == 0 {
        crate::d3d12::mtl::dynamic_vram_budget()
    } else {
        (0, 0)
    };
    let reservation = if segment == 0 {
        dxgi::video_memory_reservation()
    } else {
        0
    };
    write(p, 16, [budget, usage.min(budget), reservation, budget / 2]);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIQueryVideoMemoryInfo(p: *mut u8) -> NTSTATUS {
    status(video_memory(p))
}

unsafe fn change_reservation(p: *const u8) -> Result {
    packet(p, 32, false)?;
    current_process(read(p, 0))?;
    let [adapter, segment] = read::<[u32; 2]>(p, 8);
    adapter::current_luid(adapter)?;
    if !dxgi::change_video_memory_reservation(read(p, 24), segment, read(p, 16)) {
        return Err(INVALID);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIChangeVideoMemoryReservation(p: *const u8) -> NTSTATUS {
    status(change_reservation(p))
}

pub unsafe extern "win64" fn NtGdiDdDDIReleaseProcessVidPnSourceOwners(
    process: HANDLE,
) -> NTSTATUS {
    if let Err(error) = current_process(process) {
        return error;
    }
    let mut table = registry();
    for &device in table.devices.keys() {
        if let Err(error) = dxgi::update_kmt_owners(device, &[]) {
            return error;
        }
    }
    table.ramps.clear();
    table.primaries.clear();
    table.primary_locks.clear();
    STATUS_SUCCESS
}

// DXGIDeclareAdapterRemovalSupport is a process-wide, one-shot opt-in.
// The KMT part of the creation boundary can be checked under the same lock.
pub(crate) fn declare_removal_support() -> crate::types::HRESULT {
    removal272::declare_removal_support()
}

pub unsafe extern "win64" fn NtGdiDdDDIGetProcessDeviceRemovalSupport(p: *mut u8) -> NTSTATUS {
    if packet(p, 24, true).is_err() {
        return INVALID;
    }
    if let Err(error) = current_process(read(p, 0)) {
        return error;
    }
    let luid = read::<u64>(p, 8);
    if luid == 0 || luid != dxgi::adapter_luid() {
        return INVALID;
    }
    write(p, 16, removal272::supports_device_removal(&registry(), luid) as u8);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtGdiDdDDIQueryStatistics(p: *mut u8) -> NTSTATUS {
    // The x64 WDK fixes sizeof(D3DKMT_QUERYSTATISTICS) at 0x328. The
    // final selector begins at 0x320, after the 776-byte result union.
    if packet(p, 0x328, true).is_err() {
        return INVALID;
    }
    let kind = read::<u32>(p, 0);
    let luid = read::<u64>(p, 4);
    if luid == 0 || luid != dxgi::adapter_luid() {
        return INVALID;
    }
    if let Err(error) = current_process(read(p, 16)) {
        return error;
    }
    // Report the guest's single UMA segment, one DXGI node and active
    // display sources. Per-process commitment follows Metal allocations.
    // Do not substitute allocated bytes for physical residency, evictions
    // or DMA and GPU scheduling measurements.
    let mut result = [0u8; 776];
    let out = result.as_mut_ptr();
    match kind {
        0 => {
            let sources = crate::macos::display::monitors().len() as u32;
            write(out, 0, [1u32, 1, sources]);
            for (index, counter) in registry().stats.into_iter().enumerate() {
                counter.publish(out.add(536 + 16 * index));
            }
        }
        4 => {
            if read::<u32>(p, 800) != 0 {
                return INVALID;
            }
            let (budget, usage) = crate::d3d12::mtl::dynamic_vram_budget();
            write(out, 0, [usage, budget, 0]);
        }
        _ => return unsupported("statistics class"),
    }
    write(p, 24, result);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests;
