//! Wine 12 dlls/wined3d/{directx,wined3d_main}.c, LGPL-2.1-or-later.
//! One private software adapter with guest-visible outputs from USER32.
//! The renderer, memory segment and decoder capability reports are independent.
use super::*;
use crate::d3d12::{com::Obj, mtl};
use crate::dxgi::{self, adapter as dx};
use crate::macos::display;
use crate::misc::gdi32;
use crate::sync::{CriticalSection, EnterCriticalSection, LeaveCriticalSection};
use crate::user32::{monitor, window};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicI32, AtomicUsize},
    LazyLock, Mutex,
};

static GLOBAL_CS: CriticalSection = CriticalSection {
    debug_info: usize::MAX,
    lock_count: AtomicI32::new(-1),
    recursion_count: AtomicI32::new(0),
    owning_thread: AtomicUsize::new(0),
    lock_semaphore: 0,
    spin_count: 0,
};

pub unsafe extern "win64" fn wined3d_mutex_lock() {
    EnterCriticalSection(std::ptr::addr_of!(GLOBAL_CS).cast_mut());
}
pub unsafe extern "win64" fn wined3d_mutex_unlock() {
    LeaveCriticalSection(std::ptr::addr_of!(GLOBAL_CS).cast_mut());
}

pub(super) struct Root {
    pub flags: u32,
    adapter: Owned,
    pub windows: HashMap<usize, (usize, u32)>,
}

#[derive(Default)]
pub(super) struct Adapter {
    outputs: Vec<Owned>,
}

pub(super) struct Output {
    adapter: usize,
    ordinal: u32,
    monitor: u32,
    id: usize,
    modes: Vec<Mode>,
    selected: Option<Mode>,
    gamma_dc: usize,
}

impl Drop for Output {
    fn drop(&mut self) {
        disown(self.id);
        if self.gamma_dc != 0 {
            unsafe {
                gdi32::DeleteDC(self.gamma_dc);
            }
        }
    }
}

pub unsafe extern "win64" fn wined3d_get_renderer() -> u32 {
    3 // WINED3D_RENDERER_NO3D
}

pub unsafe extern "win64" fn wined3d_create(flags: u32) -> usize {
    let adapter = Owned::new(Adapter::default());
    let mut outputs = Vec::new();
    for (index, mon) in display::monitors().into_iter().enumerate() {
        let output = Owned::new(Output {
            adapter: adapter.key(),
            ordinal: index as u32,
            monitor: mon.id,
            id: 0,
            modes: Vec::new(),
            selected: None,
            gamma_dc: 0,
        });
        access::<Output, _>(output.key(), |o| o.id = output.key());
        outputs.push(output);
    }
    access::<Adapter, _>(adapter.key(), |a| a.outputs = outputs);
    create(Root {
        flags: flags | 2,
        adapter,
        windows: HashMap::new(),
    })
}

// names: wined3d_incref wined3d_decref
ref_pair!(Root, wined3d_incref, wined3d_decref);

pub(super) fn owns_adapter(root: usize, adapter: usize) -> bool {
    access::<Root, _>(root, |r| r.adapter.key() == adapter).unwrap_or(false)
}

pub unsafe extern "win64" fn wined3d_get_adapter(root: usize, idx: u32) -> usize {
    if idx != 0 {
        return 0;
    }
    access::<Root, _>(root, |r| r.adapter.key()).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_get_adapter_count(root: usize) -> u32 {
    is::<Root>(root) as u32
}
pub unsafe extern "win64" fn wined3d_adapter_get_output(adapter: usize, idx: u32) -> usize {
    access::<Adapter, _>(adapter, |a| {
        a.outputs.get(idx as usize).map_or(0, |o| o.key())
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_adapter_get_output_count(adapter: usize) -> u32 {
    access::<Adapter, _>(adapter, |a| a.outputs.len() as u32).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_output_get_adapter(out: usize) -> usize {
    access::<Output, _>(out, |o| o.adapter).unwrap_or(0)
}

pub const NO3D_FEATURE_LEVEL: u32 = 0x5000;
pub unsafe extern "win64" fn wined3d_get_device_caps(
    adapter: usize,
    kind: u32,
    caps: usize,
) -> i32 {
    if !is::<Adapter>(adapter) || !(1..=4).contains(&kind) || !output::<[u32; 89]>(caps) {
        return INVALID;
    }
    // Win64 wined3d_caps ends in five bools at offset 344 followed by
    // max_feature_level at 352. Don't advertise shader or draw capabilities.
    let mut words = [0u32; 89];
    words[0] = if kind == 1 { 1 } else { 2 };
    words[2] = 0x0008_0000 | 0x2000_0000; // windowed, dynamic textures
    words[3] = 0x200; // copy to system memory
    words[20] = 16384;
    words[21] = 16384;
    words[22] = 2048;
    words[45] = 16;
    words[88] = NO3D_FEATURE_LEVEL;
    write(caps, words);
    S_OK
}

pub unsafe extern "win64" fn wined3d_register_software_device(root: usize, init: usize) -> i32 {
    if !is::<Root>(root) || !valid(init, 1, false) {
        return INVALID;
    }
    log::warn!(
        "wined3d_register_software_device: rejecting plug-in init={init:#x}; NO3D does not load D3D9 software rasterizer plug-ins"
    );
    NOT_AVAILABLE
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Identifier {
    driver: usize,
    driver_size: u32,
    description: usize,
    description_size: u32,
    version: u64,
    vendor: u32,
    device: u32,
    subsystem: u32,
    revision: u32,
    device_identifier: [u8; 16],
    driver_uuid: [u8; 16],
    device_uuid: [u8; 16],
    whql_level: u32,
    luid: [u32; 2],
    video_memory: u64,
    shared_memory: u64,
}
const _: () = assert!(
    std::mem::size_of::<Identifier>() == 136 && std::mem::offset_of!(Identifier, luid) == 108
);

unsafe fn copy_name(dest: usize, size: u32, text: &str) {
    if size == 0 {
        return;
    }
    let n = text.len().min(size as usize - 1);
    std::ptr::copy_nonoverlapping(text.as_ptr(), dest as *mut u8, n);
    std::ptr::write_bytes((dest + n) as *mut u8, 0, size as usize - n);
}

pub unsafe extern "win64" fn wined3d_adapter_get_identifier(
    adapter: usize,
    _flags: u32,
    dst: usize,
) -> i32 {
    if !is::<Adapter>(adapter) || !output::<Identifier>(dst) {
        return INVALID;
    }
    // Only the two name buffers and their capacities are initialized by the caller.
    let (Some(driver), Some(driver_size), Some(description), Some(description_size)) = (
        read::<usize>(dst),
        read::<u32>(dst + 8),
        read::<usize>(dst + 16),
        read::<u32>(dst + 24),
    ) else {
        return INVALID;
    };
    if !valid(driver, driver_size as usize, true)
        || !valid(description, description_size as usize, true)
    {
        return INVALID;
    }
    let gpu = mtl::device();
    let mem = gpu.map_or(0, |d| d.reported_vram());
    let luid = dx::adapter_luid();
    copy_name(driver, driver_size, "wined3d.dll");
    copy_name(
        description,
        description_size,
        gpu.map_or("CPU (NO3D)", |d| d.name.as_str()),
    );
    write(
        dst,
        Identifier {
            driver,
            driver_size,
            description,
            description_size,
            version: dx::UMD_DRIVER_VERSION,
            vendor: dx::VENDOR_APPLE,
            device: gpu.map_or(0, |d| d.pci_device_id()),
            subsystem: dx::SUBSYS_APPLE,
            revision: dx::REVISION_APPLE,
            device_identifier: [
                0xd4, 0xcd, 0xb2, 0xae, 0x41, 0x6e, 0xea, 0x43, 0x94, 0x1c, 0x83, 0x61, 0xcc, 0x76,
                0x07, 0x81,
            ],
            // Neither Vulkan UUIDs nor a WHQL certificate exist for this adapter.
            driver_uuid: [0; 16],
            device_uuid: [0; 16],
            whql_level: 0,
            luid: [luid as u32, (luid >> 32) as u32],
            video_memory: mem,
            shared_memory: mtl::physical_memory().saturating_sub(mem),
        },
    );
    S_OK
}

pub unsafe extern "win64" fn wined3d_adapter_get_video_memory_info(
    adapter: usize,
    node: u32,
    group: u32,
    dst: usize,
) -> i32 {
    if !is::<Adapter>(adapter) || node != 0 || group > 1 || !output::<[u64; 4]>(dst) {
        return E_INVALIDARG;
    }
    let (budget, current) = if group == 0 {
        mtl::dynamic_vram_budget()
    } else {
        (0, 0)
    };
    // WineD3D puts current_reservation before available_reservation, unlike DXGI.
    write(dst, [budget, current, 0, budget / 2]);
    S_OK
}

// Use the native IDXGIAdapter3 notification list. A WineD3D caller may only
// unregister a cookie it obtained through this API.
static NOTIFICATIONS: LazyLock<Mutex<HashMap<u32, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub unsafe extern "win64" fn wined3d_adapter_register_budget_change_notification(
    adapter: usize,
    event: usize,
    cookie: usize,
) -> i32 {
    if !is::<Adapter>(adapter)
        || !output::<u32>(cookie)
        || crate::handles::get_as::<crate::handles::Event>(event as _).is_none()
    {
        return E_INVALIDARG;
    }
    let mut factory = std::ptr::null_mut();
    let hr = dxgi::CreateDXGIFactory(&dxgi::IID_IDXGIFactory, &mut factory);
    if hr < 0 {
        return hr;
    }
    let native = dx::new_adapter(factory.cast());
    Obj::<dxgi::Factory>::release(factory.cast());
    let mut key = 0u32;
    let hr = crate::com::com_call_slot(
        native.cast(),
        16,
        event as u64,
        &mut key as *mut u32 as u64,
        0,
    );
    if hr < 0 {
        Obj::release(native);
        return hr;
    }
    NOTIFICATIONS.lock().unwrap().insert(key, native as usize);
    write(cookie, key);
    S_OK
}

pub unsafe extern "win64" fn wined3d_adapter_unregister_budget_change_notification(
    cookie: u32,
) -> i32 {
    let native = NOTIFICATIONS.lock().unwrap().remove(&cookie);
    if let Some(native) = native {
        crate::com::com_call_slot(native as _, 17, cookie as u64, 0, 0);
        Obj::<dx::Adapter>::release(native as _);
    }
    S_OK
}

pub(super) type Mode = [u32; 5];
impl Output {
    fn monitor(&self) -> Option<display::Monitor> {
        display::monitors()
            .into_iter()
            .find(|m| m.id == self.monitor)
    }
    fn current(&self) -> Option<Mode> {
        let mon = self.monitor()?;
        Some(self.selected.unwrap_or([
            mon.rect.width() as u32,
            mon.rect.height() as u32,
            mon.refresh_hz,
            BGRX,
            1,
        ]))
    }
    fn modes(&mut self, format: u32, scanline: u32, cached: bool) -> Vec<Mode> {
        if scanline > 1
            || (format != 0
                && !matches!(
                    layout(format),
                    Some(Layout {
                        bytes: 4,
                        bw: 1,
                        bh: 1,
                        ..
                    })
                ))
        {
            return vec![];
        }
        if self.modes.is_empty() || !cached {
            let Some(mon) = self.monitor() else {
                return vec![];
            };
            self.modes = mon
                .effective_modes(crate::macos::single_surface_mode())
                .into_iter()
                .map(|m| [m.width, m.height, m.refresh_hz_rounded(), BGRX, 1])
                .collect();
            self.modes.dedup();
        }
        let mut modes = self.modes.clone();
        if format != 0 {
            for entry in &mut modes {
                entry[3] = format;
            }
        }
        modes
    }
}

pub unsafe extern "win64" fn wined3d_output_get_desc(out: usize, dst: usize) -> i32 {
    if !output::<[u8; 96]>(dst) {
        return INVALID;
    }
    let Some((idx, Some(mon))) = access::<Output, _>(out, |o| (o.ordinal, o.monitor())) else {
        return INVALID;
    };
    let mut device = [0u16; 32];
    for (c, ch) in device
        .iter_mut()
        .zip(format!(r"\\.\DISPLAY{}", idx + 1).encode_utf16())
    {
        *c = ch;
    }
    write(dst, idx);
    write(dst + 4, device);
    write(dst + 68, mon.rect);
    write(dst + 84, 1i32);
    write(dst + 88, monitor::hmonitor_for_id(mon.id));
    S_OK
}

pub unsafe extern "win64" fn wined3d_output_get_display_mode(
    out: usize,
    mode: usize,
    rotation: usize,
) -> i32 {
    if !output::<Mode>(mode) || (rotation != 0 && !output::<u32>(rotation)) {
        return INVALID;
    }
    let Some(Some(value)) = access::<Output, _>(out, |o| o.current()) else {
        return INVALID;
    };
    write(mode, value);
    write(rotation, 1u32);
    S_OK
}

pub unsafe extern "win64" fn wined3d_output_get_mode_count(
    out: usize,
    format: u32,
    scanline: u32,
    cached: u8,
) -> u32 {
    access::<Output, _>(out, |o| o.modes(format, scanline, cached != 0).len() as u32).unwrap_or(0)
}

pub unsafe extern "win64" fn wined3d_output_get_mode(
    out: usize,
    format: u32,
    scanline: u32,
    idx: u32,
    dst: usize,
    cached: u8,
) -> i32 {
    if !output::<Mode>(dst) {
        return INVALID;
    }
    let Some(Some(value)) = access::<Output, _>(out, |o| {
        o.modes(format, scanline, cached != 0)
            .get(idx as usize)
            .copied()
    }) else {
        return INVALID;
    };
    write(dst, value);
    S_OK
}

pub unsafe extern "win64" fn wined3d_output_find_closest_matching_mode(
    out: usize,
    dst: usize,
) -> i32 {
    let Some(mut requested) = read::<Mode>(dst) else {
        return INVALID;
    };
    if !output::<Mode>(dst) {
        return INVALID;
    }
    let Some((mut modes, Some(current))) =
        access::<Output, _>(out, |o| (o.modes(requested[3], 0, false), o.current()))
    else {
        return INVALID;
    };
    for field in [4, 2] {
        if requested[field] != 0 && modes.iter().any(|m| m[field] == requested[field]) {
            modes.retain(|m| m[field] == requested[field]);
        }
    }
    if requested[0] == 0 || requested[1] == 0 {
        requested[..2].copy_from_slice(&current[..2]);
    }
    let Some(best) = modes.into_iter().min_by_key(|m| {
        u64::from(m[0].abs_diff(requested[0])) + u64::from(m[1].abs_diff(requested[1]))
    }) else {
        return E_FAIL;
    };
    write(dst, best);
    S_OK
}

pub unsafe extern "win64" fn wined3d_output_get_raster_status(out: usize, status: usize) -> i32 {
    if !output::<[u32; 2]>(status) {
        return INVALID;
    }
    let Some(Some([_, height, hz, _, _])) = access::<Output, _>(out, |o| o.current()) else {
        return INVALID;
    };
    // Same clock-derived scan position as Wine, including its 20-line
    // vertical blank interval. This is not a GPU scanout measurement.
    let tick = crate::kernel32::time::interrupt_time_100ns();
    let frame = crate::kernel32::time::QPC_FREQUENCY as u64 / if hz == 0 { 60 } else { hz as u64 };
    let line = frame / (u64::from(height) + 20);
    if line == 0 {
        return INVALID;
    }
    let y = (tick % frame) / line;
    write(
        status,
        if y >= u64::from(height) {
            [1u32, 0]
        } else {
            [0, y as u32]
        },
    );
    S_OK
}

pub unsafe extern "win64" fn wined3d_output_set_display_mode(out: usize, mode: usize) -> i32 {
    let requested = if mode == 0 {
        None
    } else {
        let Some(m) = read::<Mode>(mode) else {
            return INVALID;
        };
        Some(m)
    };
    let Some(change) = access::<Output, _>(out, |o| {
        let before = o.current()?;
        let selected = match requested {
            Some(m) => Some(
                o.modes(m[3], m[4], false)
                    .into_iter()
                    .find(|e| e[0] == m[0] && e[1] == m[1] && (m[2] == 0 || e[2] == m[2]))?,
            ),
            None => None,
        };
        o.selected = selected;
        Some((before, o.current()?))
    }) else {
        return INVALID;
    };
    let Some((before, after)) = change else {
        return NOT_AVAILABLE;
    };
    // Like USER32, change only the guest display and notify its windows.
    if before != after {
        window::broadcast_display_change(32, after[0] as i32, after[1] as i32);
    }
    S_OK
}

pub unsafe extern "win64" fn wined3d_restore_display_modes(root: usize) -> i32 {
    let adapter = wined3d_get_adapter(root, 0);
    if adapter == 0 {
        return INVALID;
    }
    for i in 0..wined3d_adapter_get_output_count(adapter) {
        let hr = wined3d_output_set_display_mode(wined3d_adapter_get_output(adapter, i), 0);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

pub(super) unsafe fn gamma(out: usize, ramp: usize, set: bool) -> i32 {
    if !valid(ramp, 1536, !set) {
        return INVALID;
    }
    access::<Output, _>(out, |o| {
        if o.gamma_dc == 0 {
            o.gamma_dc = gdi32::CreateCompatibleDC(0);
        }
        let ok = if set {
            gdi32::SetDeviceGammaRamp(o.gamma_dc, ramp as _)
        } else {
            gdi32::GetDeviceGammaRamp(o.gamma_dc, ramp as _)
        };
        if ok != 0 {
            S_OK
        } else {
            E_FAIL
        }
    })
    .unwrap_or(INVALID)
}

pub unsafe extern "win64" fn wined3d_output_set_gamma_ramp(out: usize, ramp: usize) -> i32 {
    gamma(out, ramp, true)
}

static OWNERS: Mutex<Vec<(usize, u32, bool)>> = Mutex::new(Vec::new());
fn disown(out: usize) {
    OWNERS.lock().unwrap().retain(|&(id, _, _)| id != out);
}
pub unsafe extern "win64" fn wined3d_output_release_ownership(out: usize) {
    disown(out)
}
pub unsafe extern "win64" fn wined3d_output_take_ownership(out: usize, exclusive: i32) -> i32 {
    access::<Output, _>(out, |o| {
        let mut owners = OWNERS.lock().unwrap();
        if owners.iter().any(|&(id, monitor, locked)| {
            id != out && monitor == o.monitor && (locked || exclusive != 0)
        }) {
            return 0x887a0022u32 as i32; // DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
        }
        owners.retain(|&(id, _, _)| id != out);
        owners.push((out, o.monitor, exclusive != 0));
        S_OK
    })
    .unwrap_or(E_INVALIDARG)
}
