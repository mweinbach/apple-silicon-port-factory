//! Display-adapter discovery and local handle lifetime. Based on Wine
//! 12.0-rc2 include/{ddk/d3dkmthk,ntgdi}.h, dlls/win32u/{d3dkmt,sysparams}.c,
//! dlls/win32u/tests/d3dkmt.c and dlls/gdi32/objects.c. Copyright 1994
//! Alexandre Julliard, 2016 Henri Verbeet, 2019 Zhiyi Zhang, 2021 Jacek
//! Caban, 2024 Rémi Bernon for CodeWeavers. LGPL-2.1-or-later, see
//! LICENSE-LGPL-2.1.
//!
//! Only the existing DXGI guest adapter can be opened. KMT handles are
//! process-local integer identities. They are not kernel HANDLEs, device
//! pointers, or permission to address a physical adapter.

use super::*;
use crate::dxgi::adapter as dxgi;
use crate::user32::guest;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as i32;
const NO_MEMORY: NTSTATUS = 0xc000_0017u32 as i32;
const UNSUCCESSFUL: NTSTATUS = 0xc000_0001u32 as i32;
const BUFFER_TOO_SMALL: NTSTATUS = 0xc000_0023u32 as i32;

// sizeof(D3DKMT_ADAPTERINFO). LUID is two DWORDs aligned to four bytes.
const INFO_SIZE: usize = 20;
// Windows 11 returns the maximum capacity for the null array query, not
// the number of connected adapters (Wine's test_D3DKMTEnumAdapters2).
const MAX_ADAPTERS2: u32 = 34;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    luid: u64,
    umd_version: u64,
}

impl Identity {
    fn current() -> Option<Self> {
        let luid = dxgi::adapter_luid();
        (luid != 0).then_some(Self {
            luid,
            umd_version: dxgi::UMD_DRIVER_VERSION,
        })
    }
}

#[derive(Default)]
struct Adapters {
    next: u32,
    open: HashMap<u32, Identity>,
}

fn adapters() -> &'static Mutex<Adapters> {
    static ADAPTERS: OnceLock<Mutex<Adapters>> = OnceLock::new();
    ADAPTERS.get_or_init(Default::default)
}

impl Adapters {
    fn insert(&mut self, identity: Identity) -> Result<u32, NTSTATUS> {
        // Native local KMT handles have the upper tag set and zero low six
        // bits. Avoid handle reuse so that stale tokens cannot close a later
        // incarnation after an adapter is reopened.
        if self.next >= 1 << 24 || self.open.try_reserve(1).is_err() {
            return Err(NO_MEMORY);
        }
        let handle = 0x4000_0000 | (self.next << 6);
        self.next += 1;
        self.open.insert(handle, identity);
        Ok(handle)
    }
}

fn allocate(identity: Identity) -> Result<u32, NTSTATUS> {
    adapters()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(identity)
}

unsafe fn enumerate(count: *mut u32, out: *mut u8, capacity: u32) -> NTSTATUS {
    let Some(identity) = Identity::current() else {
        count.write_unaligned(0);
        return STATUS_SUCCESS;
    };
    if capacity == 0 {
        return BUFFER_TOO_SMALL;
    }
    if !guest::valid(out as usize, INFO_SIZE, true) {
        return INVALID_PARAMETER;
    }
    // A returned record owns a distinct open handle. Validate the whole
    // touched region and reject header overlap before acquiring one.
    if (count as usize) < (out as usize).saturating_add(INFO_SIZE)
        && (out as usize) < (count as usize).saturating_add(4)
    {
        return INVALID_PARAMETER;
    }
    let sources = crate::macos::display::monitors().len() as u32;
    let handle = match allocate(identity) {
        Ok(h) => h,
        Err(status) => return status,
    };
    // The guest compositor presents full frames. There is no preference
    // for precise present regions on this adapter.
    out.cast::<[u32; 5]>().write_unaligned([
        handle,
        identity.luid as u32,
        (identity.luid >> 32) as u32,
        sources,
        FALSE as u32,
    ]);
    count.write_unaligned(1);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtGdiDdDDIEnumAdapters(desc: *mut u8) -> NTSTATUS {
    if !guest::valid(desc as usize, 4 + 16 * INFO_SIZE, true) {
        return INVALID_PARAMETER;
    }
    enumerate(desc.cast(), desc.add(4), 16)
}

pub unsafe extern "win64" fn NtGdiDdDDIEnumAdapters2(desc: *mut u8) -> NTSTATUS {
    if !guest::valid(desc as usize, 16, false) || !guest::valid(desc as usize, 4, true) {
        return INVALID_PARAMETER;
    }
    let out = desc.add(8).cast::<*mut u8>().read_unaligned();
    if out.is_null() {
        desc.cast::<u32>().write_unaligned(MAX_ADAPTERS2);
        return STATUS_SUCCESS;
    }
    if (desc as usize) < (out as usize).saturating_add(INFO_SIZE)
        && (out as usize) < (desc as usize).saturating_add(16)
    {
        return INVALID_PARAMETER;
    }
    enumerate(desc.cast(), out, desc.cast::<u32>().read_unaligned())
}

pub(super) unsafe fn open_from_luid(desc: *mut u8) -> NTSTATUS {
    if !guest::valid(desc as usize, 12, true) || !guest::valid(desc as usize, 8, false) {
        return INVALID_PARAMETER;
    }
    let requested = desc.cast::<u64>().read_unaligned();
    if requested == 0 {
        return INVALID_PARAMETER;
    }
    let Some(identity) = Identity::current().filter(|id| id.luid == requested) else {
        return INVALID_PARAMETER;
    };
    match allocate(identity) {
        Ok(handle) => {
            desc.add(8).cast::<u32>().write_unaligned(handle);
            STATUS_SUCCESS
        }
        Err(status) => status,
    }
}

/// hAdapter, AdapterLuid and optionally VidPnSourceId are contiguous in
/// the three open descriptors. The two pointer-based forms start at byte
/// eight. The inline GDI display name occupies the first 64 bytes.
unsafe fn open_output(out: *mut u8, source: Option<u32>) -> NTSTATUS {
    let Some(identity) = Identity::current() else {
        return UNSUCCESSFUL;
    };
    if source.is_some_and(|source| source as usize >= crate::macos::display::monitors().len()) {
        return INVALID_PARAMETER;
    }
    let handle = match allocate(identity) {
        Ok(h) => h,
        Err(status) => return status,
    };
    out.cast::<u32>().write_unaligned(handle);
    out.add(4).cast::<u64>().write_unaligned(identity.luid);
    if let Some(source) = source {
        out.add(12).cast::<u32>().write_unaligned(source);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenAdapterFromDeviceName(desc: *mut u8) -> NTSTATUS {
    if !guest::valid(desc as usize, 20, true) || !guest::valid(desc as usize, 8, false) {
        return INVALID_PARAMETER;
    }
    let name = desc.cast::<*const u8>().read_unaligned();
    let Some(name) = guest::text(name, false, 128) else {
        return INVALID_PARAMETER;
    };
    if !name.starts_with(r"\\?\")
        || !name
            .eq_ignore_ascii_case(&crate::misc::setupapi::primary_display_adapter().interface_path)
    {
        return INVALID_PARAMETER;
    }
    open_output(desc.add(8), None)
}

/// GDI32 entry point. Wine uses a private NtUserCallOneParam selector
/// here. Its value is explicitly incompatible with the Windows ABI.
pub unsafe extern "win64" fn open_adapter_from_gdi_display_name(desc: *mut u8) -> NTSTATUS {
    if !guest::valid(desc as usize, 80, true) || !guest::valid(desc as usize, 64, false) {
        return UNSUCCESSFUL;
    }
    let Some(name) = guest::text(desc, false, 32) else {
        return UNSUCCESSFUL;
    };
    let Some(source) = monitor::display_source(Some(&name)) else {
        return UNSUCCESSFUL;
    };
    open_output(desc.add(64), Some(source))
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenAdapterFromHdc(desc: *mut u8) -> NTSTATUS {
    if !guest::valid(desc as usize, 24, true) || !guest::valid(desc as usize, 8, false) {
        return INVALID_PARAMETER;
    }
    let hdc = desc.cast::<usize>().read_unaligned();
    let source = gdi32::display_dc_source(hdc)
        .or_else(|| monitor::window_display_source(gdi32::dc_window_handle(hdc)));
    let Some(source) = source else {
        return INVALID_PARAMETER;
    };
    open_output(desc.add(8), Some(source))
}

pub unsafe extern "win64" fn NtGdiDdDDICloseAdapter(desc: *const u8) -> NTSTATUS {
    if !guest::valid(desc as usize, 4, false) {
        return INVALID_PARAMETER;
    }
    let handle = desc.cast::<u32>().read_unaligned();
    super::kmt::dupl384::close_adapter(|| {
        let mut table = adapters().lock().unwrap_or_else(|e| e.into_inner());
        let identity = table.open.remove(&handle).ok_or(INVALID_PARAMETER)?;
        let last = !table.open.values().any(|id| id.luid == identity.luid);
        Ok(last.then_some(identity.luid))
    })
}

fn opened(handle: u32) -> Option<Identity> {
    adapters()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .open
        .get(&handle)
        .copied()
}

pub(super) fn has_open_luid(luid: u64) -> bool {
    adapters().lock().unwrap_or_else(|e| e.into_inner())
        .open.values().any(|id| id.luid == luid)
}

pub(super) fn current_luid(handle: u32) -> Result<u64, NTSTATUS> {
    let identity = opened(handle).ok_or(INVALID_PARAMETER)?;
    if Identity::current() == Some(identity) {
        Ok(identity.luid)
    } else {
        Err(DEVICE_REMOVED)
    }
}

pub unsafe extern "win64" fn NtGdiDdDDIQueryAdapterInfo(desc: *mut u8) -> NTSTATUS {
    if !guest::valid(desc as usize, 20, false) {
        return INVALID_PARAMETER;
    }
    let [handle, kind] = desc.cast::<[u32; 2]>().read_unaligned();
    let out = desc.add(8).cast::<*mut u8>().read_unaligned();
    let size = desc.add(16).cast::<u32>().read_unaligned() as usize;
    let Some(identity) = opened(handle) else {
        return INVALID_PARAMETER;
    };
    if out.is_null() || size < 4 || !guest::valid(out as usize, 4, true) {
        return INVALID_PARAMETER;
    }
    // Values follow KMTQUERYADAPTERINFOTYPE in the Windows SDK d3dkmthk.h.
    // The guest has one unlinked DXGI adapter. Its UMD version is not a
    // substitute for a WDDM kernel driver's version or capability blocks.
    let value = match kind {
        11 | 55 => (Identity::current() != Some(identity)) as u32, // CHECKDRIVERUPDATESTATUS
        15 | 57 => {
            let render = 1;
            let display = (!crate::macos::display::monitors().is_empty()) as u32;
            render | (display << 1) // ADAPTERTYPE
        }
        18 => {
            if size < 8 || !guest::valid(out as usize, 8, true) {
                return INVALID_PARAMETER;
            }
            out.cast::<u64>().write_unaligned(identity.umd_version);
            return STATUS_SUCCESS;
        }
        30 => 1, // PHYSICALADAPTERCOUNT
        65 | 66 => {
            // D3DKMT_DRIVER_DESCRIPTION contains WCHAR[4096]. The display
            // and render identities share the DriverDesc used by the guest
            // display registry key, DXCore and SetupAPI.
            const CHARS: usize = 4096;
            if size < CHARS * 2 || !guest::valid(out as usize, CHARS * 2, true) {
                return INVALID_PARAMETER;
            }
            if Identity::current() != Some(identity) {
                return DEVICE_REMOVED;
            }
            let display = crate::misc::setupapi::primary_display_adapter();
            let desc = crate::strings::to_wide_z(&display.name);
            if desc.len() > CHARS {
                return BUFFER_TOO_SMALL;
            }
            std::ptr::copy_nonoverlapping(desc.as_ptr().cast::<u8>(), out, desc.len() * 2);
            return STATUS_SUCCESS;
        }
        _ => {
            log::warn!("NtGdiDdDDIQueryAdapterInfo: unsupported query {kind}, size {size}");
            return STATUS_NOT_IMPLEMENTED;
        }
    };
    out.cast::<u32>().write_unaligned(value);
    STATUS_SUCCESS
}

const PRESENT_OCCLUDED: NTSTATUS = 0xc01e_0006u32 as i32;
const INVALID_SOURCE: NTSTATUS = 0xc01e_0304u32 as i32;
const DEVICE_REMOVED: NTSTATUS = 0xc000_02b6u32 as i32;

pub unsafe extern "win64" fn NtGdiDdDDICheckVidPnExclusiveOwnership(desc: *const u8) -> NTSTATUS {
    if !guest::valid(desc as usize, 8, false) {
        return INVALID_PARAMETER;
    }
    let [handle, source] = desc.cast::<[u32; 2]>().read_unaligned();
    let Some(identity) = opened(handle) else {
        return INVALID_PARAMETER;
    };
    if Identity::current() != Some(identity) {
        return DEVICE_REMOVED;
    }
    let monitors = crate::macos::display::monitors();
    let Some(monitor) = monitors.get(source as usize) else {
        return INVALID_SOURCE;
    };
    // Native observations in Wine's test_D3DKMTCheckVidPnExclusiveOwnership
    // distinguish the status of this query from that of *setting* an owner.
    if dxgi::monitor_exclusively_owned(monitor.id) {
        PRESENT_OCCLUDED
    } else {
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn NtGdiDdDDICheckOcclusion(desc: *const u8) -> NTSTATUS {
    if !guest::valid(desc as usize, std::mem::size_of::<HWND>(), false) {
        return INVALID_PARAMETER;
    }
    let hwnd = desc.cast::<usize>().read_unaligned();
    let client = if hwnd == window::DESKTOP_HWND {
        u32_misc::virtual_screen()
    } else {
        if hwnd == 0 || !window::exists(hwnd) {
            return INVALID_PARAMETER;
        }
        let Some(origin) = window::client_origin_screen(hwnd) else {
            return INVALID_PARAMETER;
        };
        let Some((width, height)) = window::client_size(hwnd) else {
            return INVALID_PARAMETER;
        };
        RECT::new(
            origin.x,
            origin.y,
            origin.x.saturating_add(width),
            origin.y.saturating_add(height),
        )
    };
    if client.left >= client.right || client.top >= client.bottom {
        return STATUS_SUCCESS;
    }
    let mut composition = FALSE;
    if crate::misc::dwmapi::DwmIsCompositionEnabled(&mut composition) != S_OK {
        return UNSUCCESSFUL;
    }
    // D3DKMTCheckOcclusion queries presentation availability, not whether
    // another window covers this HWND. A composed desktop remains available
    // while at least one output is unowned. A noncomposited client needs an
    // unowned output intersecting it. See Microsoft's CheckOcclusion remarks
    // and the single- vs multi-monitor cases in Wine's native tests.
    for monitor in crate::macos::display::monitors() {
        if (composition != FALSE || client.intersect(&monitor.rect).is_some())
            && !dxgi::monitor_exclusively_owned(monitor.id)
        {
            return STATUS_SUCCESS;
        }
    }
    PRESENT_OCCLUDED
}
