//! Wine 12 dlls/wined3d/{swapchain,device}.c object and buffer lifetimes
//! (LGPL-2.1-or-later). Only the implicit chain installs device targets.
use super::*;
use crate::kernel32::{process, threads};

pub(super) struct Buffers {
    pub front: Owned,
    pub back: Vec<Owned>,
    target: Option<Owned>,
    depth: Option<Owned>,
}
impl Buffers {
    unsafe fn new(device: usize, desc: ChainDesc) -> Result<Self, i32> {
        if desc.count > 16
            || desc.width == 0
            || desc.height == 0
            || desc.effect > 6
            || layout(desc.format).is_none()
            || (desc.flags & 1 != 0 && desc.samples != 0 && desc.flags & 0x200000 == 0)
        {
            return Err(INVALID);
        }
        if desc.samples != 0
            || !matches!(
                desc.format,
                1..=8 | P8 | 38 | 52 | RGBA | 59 | RGB565 | 117 | BGRA | BGRX | 121 | 123
            )
        {
            log::warn!(
                "wined3d_swapchain: rejecting unsupported format {} or multisampling ({} samples) on NO3D",
                desc.format,
                desc.samples
            );
            return Err(NOT_AVAILABLE);
        }
        if desc.auto_depth != 0 && !matches!(desc.depth_format, 21..=25 | 48 | 70 | 75 | 85) {
            return Err(INVALID);
        }
        let base = Desc {
            kind: 3,
            format: desc.format,
            usage: 0x02000000,
            access: if desc.flags & 1 != 0 { 14 } else { 2 },
            width: desc.width,
            height: desc.height,
            depth: 1,
            ..Default::default()
        };
        let flags = if desc.flags & 0x8000 != 0 { 8 } else { 0 };
        let front = chain_texture(device, base, flags)?;
        let mut back = Vec::with_capacity(desc.count as usize);
        for _ in 0..desc.count {
            back.push(chain_texture(
                device,
                Desc {
                    bind: desc.bind,
                    ..base
                },
                flags,
            )?);
        }
        let target = if desc.flags & IMPLICIT != 0 && desc.bind & 0x20 != 0 && !back.is_empty() {
            Some(view(back[0].key())?)
        } else {
            None
        };
        let depth = if desc.auto_depth != 0 {
            let depth = chain_texture(
                device,
                Desc {
                    format: desc.depth_format,
                    usage: 0,
                    bind: 0x40,
                    access: 2,
                    ..base
                },
                0,
            )?;
            Some(view(depth.key())?)
        } else {
            None
        };
        Ok(Self {
            front,
            back,
            target,
            depth,
        })
    }
    fn associate(&self, chain: usize) {
        for texture in std::iter::once(&self.front).chain(&self.back) {
            access::<Resource, _>(texture.key(), |r| r.swapchain = chain);
        }
    }
    fn busy(&self) -> bool {
        std::iter::once(&self.front)
            .chain(&self.back)
            .any(|v| surface(v.key(), 0).is_none_or(|s| s.busy))
    }
}
impl Drop for Buffers {
    fn drop(&mut self) {
        self.associate(0);
    }
}
unsafe fn view(resource: usize) -> Result<Owned, i32> {
    let mut target = 0usize;
    let hr = wined3d_rendertarget_view_create_from_sub_resource(
        resource,
        0,
        0,
        0,
        &mut target as *mut _ as usize,
    );
    if hr < 0 {
        return Err(hr);
    }
    Owned::adopt::<Target>(target).ok_or(INVALID)
}
pub(super) struct Chain {
    pub device: Owned,
    pub state: Owned,
    pub buffers: Buffers,
    pub window: usize,
    pub palette: Option<Owned>,
    pub semaphore: usize,
    pub latency: u32,
    pub implicit: bool,
    parent: Parent,
    key: usize,
}
impl Drop for Chain {
    fn drop(&mut self) {
        unsafe {
            if self.implicit && self.key != 0 {
                let detached = access::<Device, _>(self.device.key(), |d| {
                    let was = d.swapchains.contains(&self.key);
                    d.swapchains.retain(|key| *key != self.key);
                    was
                });
                if detached == Some(true) {
                    wined3d_device_context_reset_state(wined3d_device_get_immediate_context(
                        self.device.key(),
                    ));
                }
            }
            threads::CloseHandle(self.semaphore as _);
        }
    }
}

pub(super) fn chain_desc(chain: usize) -> Option<ChainDesc> {
    let state = access::<Chain, _>(chain, |c| c.state.clone())?;
    access::<ChainState, _>(state.key(), |s| s.desc)
}
fn hr_last_error() -> i32 {
    let code = crate::teb::last_error();
    if code == 0 {
        E_FAIL
    } else {
        (0x80070000u32 | (code & 0xffff)) as i32
    }
}
unsafe fn bind_implicit(chain: usize, reset: bool) -> i32 {
    let Some((device, target, depth)) = access::<Chain, _>(chain, |c| {
        (c.device.key(), id(&c.buffers.target), id(&c.buffers.depth))
    }) else {
        return INVALID;
    };
    let ctx = wined3d_device_get_immediate_context(device);
    if reset {
        wined3d_device_context_reset_state(ctx);
    }
    let hr = wined3d_device_context_set_rendertarget_views(
        ctx,
        0,
        1,
        &target as *const _ as usize,
        i32::from(reset && target != 0),
    );
    if hr < 0 {
        return hr;
    }
    let hr = wined3d_device_context_set_depth_stencil_view(ctx, depth);
    if hr < 0 {
        return hr;
    }
    if reset {
        let flags = u32::from(target != 0) | if depth != 0 { 6 } else { 0 };
        if flags == 0 {
            return S_OK;
        }
        let black = [0f32; 4];
        return clear_device(device, 0, 0, flags, black.as_ptr() as usize, 1., 0);
    }
    S_OK
}

pub unsafe extern "win64" fn wined3d_swapchain_create(
    device: usize,
    desc: usize,
    state_parent: usize,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    if !output::<usize>(dst) || (ops != 0 && !valid(ops, 8, false)) {
        return INVALID;
    }
    let Some(mut desc) = read::<ChainDesc>(desc) else {
        return INVALID;
    };
    let Some(owner) = Owned::acquire::<Device>(device) else {
        return INVALID;
    };
    let Some((root, window, latency, taken)) = access::<Device, _>(device, |d| {
        (d.root.key(), d.window, d.latency, !d.swapchains.is_empty())
    }) else {
        return INVALID;
    };
    match access::<Root, _>(root, |r| r.flags & 2 != 0) {
        Some(true) => {}
        Some(false) => {
            log::warn!("wined3d_swapchain_create: swapchains require a WINED3D_NO3D root");
            return NOT_AVAILABLE;
        }
        None => return INVALID,
    }
    let implicit = desc.flags & IMPLICIT != 0;
    if implicit && taken {
        return INVALID;
    }
    if desc.window == 0 {
        desc.window = window;
    }
    let state = match ChainState::new(root, desc, desc.window, state_parent, true) {
        Ok(s) => s,
        Err(e) => return e,
    };
    desc = state.desc;
    let buffers = match Buffers::new(device, desc) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let state = Owned::new(state);
    if desc.windowed == 0 {
        let hr = wined3d_swapchain_state_set_fullscreen(state.key(), &desc as *const _ as usize, 0);
        if hr < 0 {
            return hr;
        }
    }
    let latency = if desc.flags & WAITABLE != 0 {
        1
    } else {
        latency
    };
    if latency == 0 || latency > i32::MAX as u32 {
        return INVALID;
    }
    let semaphore = threads::CreateSemaphoreW(
        std::ptr::null_mut(),
        latency as i32,
        i32::MAX,
        std::ptr::null(),
    );
    if semaphore.is_null() {
        return hr_last_error();
    }
    let object = Owned::new(Chain {
        device: owner,
        state,
        buffers,
        window: desc.window,
        palette: None,
        semaphore: semaphore as usize,
        latency,
        implicit,
        parent: Parent::default(),
        key: 0,
    });
    let key = object.key();
    access::<Chain, _>(key, |c| {
        c.key = key;
        c.buffers.associate(key);
    });
    if implicit {
        if access::<Device, _>(device, |d| {
            if !d.swapchains.is_empty() {
                return false;
            }
            d.swapchains.push(key);
            true
        }) != Some(true)
        {
            return INVALID;
        }
        let hr = bind_implicit(key, true);
        if hr < 0 {
            return hr;
        }
    }
    let Some(parent) = Parent::new(parent, ops) else {
        return INVALID;
    };
    access::<Chain, _>(key, |c| c.parent = parent);
    write(dst, object.into_key());
    S_OK
}
// names: wined3d_swapchain_incref wined3d_swapchain_decref
ref_pair!(Chain, wined3d_swapchain_incref, wined3d_swapchain_decref);

pub unsafe extern "win64" fn wined3d_swapchain_get_device(chain: usize) -> usize {
    access::<Chain, _>(chain, |c| c.device.key()).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_swapchain_get_parent(chain: usize) -> usize {
    access::<Chain, _>(chain, |c| c.parent.addr).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_swapchain_get_state(chain: usize) -> usize {
    access::<Chain, _>(chain, |c| c.state.key()).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_swapchain_get_desc(chain: usize, dst: usize) {
    if let Some(desc) = chain_desc(chain) {
        write(dst, desc);
    }
}
pub unsafe extern "win64" fn wined3d_swapchain_get_back_buffer(chain: usize, index: u32) -> usize {
    access::<Chain, _>(chain, |c| {
        c.buffers.back.get(index as usize).map_or(0, Owned::key)
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_swapchain_get_front_buffer(chain: usize) -> usize {
    access::<Chain, _>(chain, |c| c.buffers.front.key()).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_swapchain_set_palette(chain: usize, palette: usize) {
    let new = if palette == 0 {
        None
    } else {
        let Some(p) = Owned::acquire::<Palette>(palette) else {
            return;
        };
        Some(p)
    };
    access::<Chain, _>(chain, |c| c.palette = new);
}
pub unsafe extern "win64" fn wined3d_swapchain_set_window(chain: usize, window: usize) {
    let Some(desc) = chain_desc(chain) else {
        return;
    };
    access::<Chain, _>(chain, |c| {
        c.window = if window != 0 { window } else { desc.window }
    });
}
pub unsafe extern "win64" fn wined3d_swapchain_get_display_mode(
    chain: usize,
    mode: usize,
    rotation: usize,
) -> i32 {
    let Some(desc) = chain_desc(chain) else {
        return INVALID;
    };
    wined3d_output_get_display_mode(desc.output, mode, rotation)
}
pub unsafe extern "win64" fn wined3d_swapchain_get_raster_status(
    chain: usize,
    status: usize,
) -> i32 {
    let Some(desc) = chain_desc(chain) else {
        return INVALID;
    };
    wined3d_output_get_raster_status(desc.output, status)
}
pub unsafe extern "win64" fn wined3d_swapchain_get_gamma_ramp(chain: usize, ramp: usize) -> i32 {
    let Some(desc) = chain_desc(chain) else {
        return INVALID;
    };
    gamma(desc.output, ramp, false)
}
pub unsafe extern "win64" fn wined3d_swapchain_set_gamma_ramp(
    chain: usize,
    _flags: u32,
    ramp: usize,
) -> i32 {
    let Some(desc) = chain_desc(chain) else {
        return INVALID;
    };
    gamma(desc.output, ramp, true)
}
pub unsafe extern "win64" fn wined3d_device_get_display_mode(
    dev: usize,
    index: u32,
    mode: usize,
    rotation: usize,
) -> i32 {
    wined3d_swapchain_get_display_mode(wined3d_device_get_swapchain(dev, index), mode, rotation)
}
pub unsafe extern "win64" fn wined3d_device_get_raster_status(
    dev: usize,
    index: u32,
    status: usize,
) -> i32 {
    wined3d_swapchain_get_raster_status(wined3d_device_get_swapchain(dev, index), status)
}
pub unsafe extern "win64" fn wined3d_device_get_gamma_ramp(dev: usize, index: u32, ramp: usize) {
    wined3d_swapchain_get_gamma_ramp(wined3d_device_get_swapchain(dev, index), ramp);
}
pub unsafe extern "win64" fn wined3d_device_set_gamma_ramp(
    dev: usize,
    index: u32,
    flags: u32,
    ramp: usize,
) {
    wined3d_swapchain_set_gamma_ramp(wined3d_device_get_swapchain(dev, index), flags, ramp);
}

pub unsafe extern "win64" fn wined3d_swapchain_get_frame_latency_waitable_object(
    chain: usize,
) -> usize {
    if chain_desc(chain).is_none_or(|d| d.flags & WAITABLE == 0) {
        return 0;
    }
    access::<Chain, _>(chain, |c| {
        let process = process::GetCurrentProcess();
        let mut out = std::ptr::null_mut();
        if threads::DuplicateHandle(process, c.semaphore as _, process, &mut out, 0, 0, 2) == 0 {
            0
        } else {
            out as usize
        }
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_swapchain_get_max_frame_latency(
    chain: usize,
    dst: usize,
) -> i32 {
    if !output::<u32>(dst) || chain_desc(chain).is_none_or(|d| d.flags & WAITABLE == 0) {
        return INVALID;
    }
    access::<Chain, _>(chain, |c| {
        write(dst, c.latency);
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_swapchain_set_max_frame_latency(chain: usize, n: u32) -> i32 {
    if n == 0 || n > i32::MAX as u32 || chain_desc(chain).is_none_or(|d| d.flags & WAITABLE == 0) {
        return INVALID;
    }
    access::<Chain, _>(chain, |c| {
        if n > c.latency
            && threads::ReleaseSemaphore(
                c.semaphore as _,
                (n - c.latency) as i32,
                std::ptr::null_mut(),
            ) == 0
        {
            return hr_last_error();
        }
        c.latency = n;
        S_OK
    })
    .unwrap_or(INVALID)
}

// Build all replacement surfaces before disconnecting the existing ones. A
// mapped surface must never lose its caller-visible backing memory on failure.
unsafe fn replace_buffers(chain: usize, mut next: ChainDesc, reset: Option<(usize, bool)>) -> i32 {
    let Some(_pin) = Owned::acquire::<Chain>(chain) else {
        return INVALID;
    };
    let Some((device, state, busy, implicit)) = access::<Chain, _>(chain, |c| {
        (c.device.key(), c.state.key(), c.buffers.busy(), c.implicit)
    }) else {
        return INVALID;
    };
    if busy {
        return SURFACE_BUSY;
    }
    let Some((old, original, root)) =
        access::<ChainState, _>(state, |s| (s.desc, s.original, s.root.key()))
    else {
        return INVALID;
    };
    if !owns_adapter(root, wined3d_output_get_adapter(next.output)) {
        return INVALID;
    }
    if next.width == 0 || next.height == 0 {
        let Some([_, _, w, h]) = client(next.window) else {
            return INVALID;
        };
        if next.width == 0 {
            next.width = w.max(0) as u32;
        }
        if next.height == 0 {
            next.height = h.max(0) as u32;
        }
    }
    if next.format == 0 {
        if next.windowed == 0 {
            return INVALID;
        }
        next.format = original[3];
    }
    // The implicit-chain slot and the waitable handle survive a resize.
    next.flags = (next.flags & !(IMPLICIT | WAITABLE)) | (old.flags & (IMPLICIT | WAITABLE));
    // Wine 12 does not allow the number of back buffers to change in place.
    next.count = old.count;
    if reset.is_none() && next == old {
        return S_OK;
    }
    let buffers = match Buffers::new(device, next) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Some((mode, _)) = reset {
        if mode != 0 || old.windowed != next.windowed || next.windowed == 0 {
            let hr =
                wined3d_swapchain_state_set_fullscreen(state, &next as *const _ as usize, mode);
            if hr < 0 {
                return hr;
            }
        }
    }
    let old_buffers = access::<Chain, _>(chain, |c| {
        if c.buffers.busy() {
            return None;
        }
        access::<ChainState, _>(state, |s| s.desc = next)?;
        if next.window != old.window {
            c.window = next.window;
        }
        buffers.associate(chain);
        Some(std::mem::replace(&mut c.buffers, buffers))
    })
    .flatten();
    if old_buffers.is_none() {
        return SURFACE_BUSY;
    }
    if implicit {
        let clear = reset.is_some_and(|(_, clear)| clear);
        let hr = bind_implicit(chain, clear);
        if hr < 0 {
            return hr;
        }
        if clear {
            access::<Device, _>(device, |d| d.in_scene = false);
        }
    }
    drop(old_buffers);
    S_OK
}
pub unsafe extern "win64" fn wined3d_swapchain_resize_buffers(
    chain: usize,
    _count: u32,
    width: u32,
    height: u32,
    format: u32,
    samples: u32,
    quality: u32,
    flags: u32,
) -> i32 {
    let Some(old) = chain_desc(chain) else {
        return INVALID;
    };
    let next = ChainDesc {
        width,
        height,
        format,
        samples,
        quality,
        flags: if flags == 0 { old.flags } else { flags },
        ..old
    };
    replace_buffers(chain, next, None)
}
pub unsafe extern "win64" fn wined3d_device_reset(
    device: usize,
    desc: usize,
    mode: usize,
    callback: usize,
    reset_state: i32,
) -> i32 {
    let Some(mut next) = read::<ChainDesc>(desc) else {
        return INVALID;
    };
    let chain = wined3d_device_get_swapchain(device, 0);
    let Some(_pin) = Owned::acquire::<Chain>(chain) else {
        return INVALID;
    };
    if mode != 0 && !valid(mode, std::mem::size_of::<Mode>(), false) {
        return INVALID;
    }
    if next.window == 0 {
        next.window = access::<Device, _>(device, |d| d.window).unwrap_or(0);
        if next.window == 0 {
            next.window = chain_desc(chain).map_or(0, |d| d.window);
        }
    }
    if reset_state != 0 && callback != 0 {
        for key in instances::<Resource>() {
            let Some(_resource) = Owned::acquire::<Resource>(key) else {
                continue;
            };
            if !resource_for(device, key, None) {
                continue;
            }
            let hr = crate::call_guest8(callback, key as u64, 0, 0, 0, 0, 0, 0, 0) as i32;
            if hr < 0 {
                return hr;
            }
        }
    }
    replace_buffers(chain, next, Some((mode, reset_state != 0)))
}
