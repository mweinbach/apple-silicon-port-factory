//! Native implementation of Wine 12 dlls/wined3d/{device,directx,stateblock,
//! wined3d_main}.c object contracts (LGPL-2.1-or-later).
use super::*;
use crate::misc::uxtheme;
use crate::user32::{cursor, window};

#[derive(Clone, Copy, Default)]
pub(super) struct DeviceParent {
    pub addr: usize,
    pub ops: [usize; 4],
}

impl DeviceParent {
    unsafe fn notify(self, idx: usize, value: usize) {
        if self.ops[idx] != 0 {
            crate::call_guest8(
                self.ops[idx],
                self.addr as u64,
                value as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }
}

pub(super) struct Device {
    pub root: Owned,
    pub adapter: usize,
    pub alignment: u32,
    pub parent: DeviceParent,
    pub kind: u32,
    pub window: usize,
    pub focus: usize,
    pub flags: u32,
    pub context: Owned,
    pub swapchains: Vec<usize>,
    pub latency: u32,
    pub in_scene: bool,
    clip: [u32; 2],
    software: i32,
    pub cursor: usize,
    pub cursor_visible: i32,
    cursor_pos: [i32; 2],
    pub allocated: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            if self.focus != 0 {
                remove_focus(self.focus);
            }
            if self.cursor != 0 {
                cursor::DestroyCursor(self.cursor);
            }
        }
    }
}

unsafe fn select_level(levels: usize, count: u32) -> Result<u32, i32> {
    let Some(levels) = array::<u32>(levels, count, 256) else {
        return Err(INVALID);
    };
    levels
        .into_iter()
        .find(|l| *l == NO3D_FEATURE_LEVEL)
        .ok_or(E_FAIL)
}

pub unsafe extern "win64" fn wined3d_device_create(
    root: usize,
    adapter: usize,
    kind: u32,
    window: usize,
    flags: u32,
    alignment: u8,
    levels: usize,
    count: u32,
    parent: usize,
    dst: usize,
) -> i32 {
    if !owns_adapter(root, adapter)
        || !(1..=4).contains(&kind)
        || !output::<usize>(dst)
        || !alignment.max(1).is_power_of_two()
    {
        return INVALID;
    }
    let level = match select_level(levels, count) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let parent = if parent == 0 {
        DeviceParent::default()
    } else {
        let Some(ops) = read::<usize>(parent).and_then(|ptr| read::<[usize; 4]>(ptr)) else {
            return INVALID;
        };
        DeviceParent { addr: parent, ops }
    };
    let Some(root) = Owned::acquire::<Root>(root) else {
        return INVALID;
    };
    let context = Owned::new(Context::new(0, level, false));
    let ctx = context.key();
    let dev = create(Device {
        root,
        adapter,
        alignment: u32::from(alignment.max(1)),
        parent,
        kind,
        window,
        focus: 0,
        flags,
        context,
        swapchains: Vec::new(),
        latency: 3,
        in_scene: false,
        clip: [0; 2],
        software: 0,
        cursor: 0,
        cursor_visible: 0,
        cursor_pos: [0; 2],
        allocated: Default::default(),
    });
    access::<Context, _>(ctx, |c| {
        c.device = dev;
        access::<State, _>(c.state.key(), |s| s.device = dev);
    });
    write(dst, dev);
    parent.notify(0, dev);
    S_OK
}

// names: wined3d_device_incref wined3d_device_decref
ref_pair!(Device, wined3d_device_incref, wined3d_device_decref);

pub unsafe extern "win64" fn wined3d_device_get_wined3d(dev: usize) -> usize {
    access::<Device, _>(dev, |d| d.root.key()).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_get_immediate_context(dev: usize) -> usize {
    access::<Device, _>(dev, |d| d.context.key()).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_get_state(dev: usize) -> usize {
    access::<Context, _>(wined3d_device_get_immediate_context(dev), |c| c.state.key()).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_get_creation_parameters(dev: usize, dst: usize) {
    if !output::<[u8; 24]>(dst) {
        return;
    }
    access::<Device, _>(dev, |d| {
        write(dst, [0, d.kind]);
        write(dst + 8, d.window);
        write(dst + 16, d.flags);
    });
}
pub unsafe extern "win64" fn wined3d_device_get_device_caps(dev: usize, dst: usize) -> i32 {
    access::<Device, _>(dev, |d| wined3d_get_device_caps(d.adapter, d.kind, dst)).unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_device_set_multithreaded(dev: usize) {
    access::<Device, _>(dev, |d| d.flags |= 4);
}
pub unsafe extern "win64" fn wined3d_device_get_available_texture_mem(dev: usize) -> u32 {
    let Some(used) = access::<Device, _>(dev, |d| {
        d.allocated.load(std::sync::atomic::Ordering::Relaxed)
    }) else {
        return 0;
    };
    let (budget, current) = crate::d3d12::mtl::dynamic_vram_budget();
    budget
        .saturating_sub(current)
        .saturating_sub(used)
        .min(u32::MAX as u64) as u32
}
pub unsafe extern "win64" fn wined3d_device_begin_scene(dev: usize) -> i32 {
    access::<Device, _>(dev, |d| {
        if std::mem::replace(&mut d.in_scene, true) {
            INVALID
        } else {
            S_OK
        }
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_device_end_scene(dev: usize) -> i32 {
    access::<Device, _>(dev, |d| {
        if std::mem::take(&mut d.in_scene) {
            S_OK
        } else {
            INVALID
        }
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_device_get_clip_status(dev: usize, dst: usize) -> i32 {
    if !output::<[u32; 2]>(dst) {
        return INVALID;
    }
    access::<Device, _>(dev, |d| {
        write(dst, d.clip);
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_device_set_clip_status(dev: usize, src: usize) -> i32 {
    let Some(value) = read::<[u32; 2]>(src) else {
        return INVALID;
    };
    access::<Device, _>(dev, |d| {
        d.clip = value;
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_device_set_software_vertex_processing(
    dev: usize,
    software: i32,
) {
    access::<Device, _>(dev, |d| d.software = software);
}
pub unsafe extern "win64" fn wined3d_device_get_software_vertex_processing(dev: usize) -> i32 {
    access::<Device, _>(dev, |d| d.software).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_get_npatch_mode(_dev: usize) -> f32 {
    // NO3D does not offer tessellation.
    0.0
}
pub(super) unsafe extern "win64" fn set_npatch(dev: usize, segments: f32) -> i32 {
    if !is::<Device>(dev) || !segments.is_finite() || segments < 0.0 {
        return INVALID;
    }
    if segments < 1.0 {
        return S_OK;
    }
    log::warn!(
        "wined3d_device_set_npatch_mode: rejecting segments={segments}; NO3D does not advertise N-patch tessellation"
    );
    NOT_AVAILABLE
}
pub unsafe extern "win64" fn wined3d_device_set_dialog_box_mode(dev: usize, enable: i32) -> i32 {
    let Some(implicit) = access::<Device, _>(dev, |d| d.swapchains.first().copied()) else {
        return INVALID;
    };
    // Dialogs are always permitted by the windowed CPU path; fullscreen requires a lockable GDI-compatible backbuffer.
    if enable != 0 {
        if let Some(desc) = implicit.and_then(chain_desc) {
            if desc.windowed == 0
                && (desc.flags & 1 == 0
                    || desc.samples != 0
                    || !matches!(desc.format, RGB565 | 2 | BGRA | BGRX))
            {
                return INVALID;
            }
        }
        return S_OK;
    }
    log::warn!(
        "wined3d_device_set_dialog_box_mode: cannot suppress GDI dialogs on NO3D (no exclusive hardware surface)"
    );
    NOT_AVAILABLE
}
pub unsafe extern "win64" fn wined3d_device_get_swapchain_count(dev: usize) -> u32 {
    access::<Device, _>(dev, |d| d.swapchains.len() as u32).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_get_swapchain(dev: usize, idx: u32) -> usize {
    access::<Device, _>(dev, |d| {
        d.swapchains.get(idx as usize).copied().unwrap_or(0)
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_get_max_frame_latency(dev: usize) -> u32 {
    access::<Device, _>(dev, |d| d.latency).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_set_max_frame_latency(dev: usize, latency: u32) {
    let latency = if latency == 0 { 3 } else { latency };
    let chains = access::<Device, _>(dev, |d| {
        d.latency = latency;
        d.swapchains.clone()
    })
    .unwrap_or_default();
    for chain in chains {
        wined3d_swapchain_set_max_frame_latency(chain, latency);
    }
}

pub unsafe extern "win64" fn wined3d_device_set_cursor_position(
    dev: usize,
    x: i32,
    y: i32,
    _flags: u32,
) {
    if access::<Device, _>(dev, |d| {
        d.cursor_pos = [x, y];
        d.cursor != 0
    })
    .unwrap_or(false)
    {
        cursor::SetCursorPos(x, y);
    }
}
pub unsafe extern "win64" fn wined3d_device_show_cursor(dev: usize, show: i32) -> i32 {
    let Some((old, handle)) = access::<Device, _>(dev, |d| {
        let old = d.cursor_visible;
        if d.cursor != 0 {
            if show != 0 && old == 0 {
                let p = cursor::cursor_pos();
                d.cursor_pos = [p.x, p.y];
            }
            d.cursor_visible = show;
        }
        (old, d.cursor)
    }) else {
        return 0;
    };
    if handle != 0 {
        cursor::SetCursor(if show != 0 { handle } else { 0 });
    }
    old
}

// Window registrations made by the object store flags. The device's focus
// registration subclasses the actual guest window and chains its old procedure.
unsafe extern "win64" fn focus_proc(
    hwnd: usize,
    msg: u32,
    w: usize,
    l: isize,
    _key: usize,
    dev: usize,
) -> isize {
    match msg {
        2 => {
            access::<Device, _>(dev, |d| {
                if d.focus == hwnd {
                    d.focus = 0;
                }
            });
            remove_focus(hwnd);
        }
        0x7e | 0x1c => {
            if let Some(parent) = access::<Device, _>(dev, |d| d.parent) {
                if msg == 0x7e {
                    parent.notify(1, 0)
                } else {
                    parent.notify(2, w)
                }
            }
        }
        _ => (),
    }
    uxtheme::DefSubclassProc(hwnd as _, msg, w, l)
}

unsafe fn remove_focus(hwnd: usize) {
    if window::exists(hwnd) {
        uxtheme::RemoveWindowSubclass(hwnd as _, focus_proc as *const () as usize, 0);
    }
}

pub unsafe extern "win64" fn wined3d_register_window(
    root: usize,
    hwnd: usize,
    dev: usize,
    flags: u32,
) -> i32 {
    if !window::exists(hwnd) || (dev != 0 && !is::<Device>(dev)) {
        return 0;
    }
    if root != 0 {
        if dev != 0 && wined3d_device_get_wined3d(dev) != root {
            return 0;
        }
        return access::<Root, _>(root, |r| {
            r.windows.insert(hwnd, (dev, flags));
            1
        })
        .unwrap_or(0);
    }
    let proc = focus_proc as *const () as usize;
    crate::register_native_va(proc as u64, proc);
    uxtheme::SetWindowSubclass(hwnd as _, proc, 0, dev)
}

pub unsafe extern "win64" fn wined3d_unregister_windows(root: usize) {
    access::<Root, _>(root, |r| r.windows.clear());
}
pub unsafe extern "win64" fn wined3d_device_acquire_focus_window(dev: usize, hwnd: usize) -> i32 {
    if !is::<Device>(dev) || hwnd == 0 {
        return INVALID;
    }
    if wined3d_register_window(0, hwnd, dev, 0) == 0 {
        return E_FAIL;
    }
    if let Some(prev) = access::<Device, _>(dev, |d| std::mem::replace(&mut d.focus, hwnd)) {
        if prev != 0 && prev != hwnd {
            remove_focus(prev);
        }
    }
    window::SetWindowPos(hwnd as _, std::ptr::null_mut(), 0, 0, 0, 0, 3);
    S_OK
}
pub unsafe extern "win64" fn wined3d_device_release_focus_window(dev: usize) {
    if let Some(hwnd) = access::<Device, _>(dev, |d| std::mem::take(&mut d.focus)) {
        if hwnd != 0 {
            remove_focus(hwnd);
        }
    }
}

pub(super) struct Context {
    pub device: usize,
    pub state: Owned,
    pub deferred: bool,
    pub commands: Vec<Command>,
    pub maps: std::collections::HashMap<(usize, u32), DeferredMap>,
}

pub(super) struct State {
    pub device: usize,
    pub level: u32,
    pub pipeline: Pipeline,
}

impl Context {
    fn new(device: usize, level: u32, deferred: bool) -> Self {
        Self {
            device,
            state: Owned::new(State {
                device,
                level,
                pipeline: Pipeline::default(),
            }),
            deferred,
            commands: vec![],
            maps: Default::default(),
        }
    }
}

pub unsafe extern "win64" fn wined3d_state_create(
    dev: usize,
    levels: usize,
    count: u32,
    dst: usize,
) -> i32 {
    if !is::<Device>(dev) || !output::<usize>(dst) {
        return INVALID;
    }
    let level = match select_level(levels, count) {
        Ok(v) => v,
        Err(e) => return e,
    };
    write(
        dst,
        create(State {
            device: dev,
            level,
            pipeline: Pipeline::default(),
        }),
    );
    S_OK
}
pub unsafe extern "win64" fn wined3d_state_get_feature_level(state: usize) -> u32 {
    access::<State, _>(state, |s| s.level).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_state_destroy(state: usize) {
    release::<State>(state);
}
pub unsafe extern "win64" fn wined3d_device_context_set_state(ctx: usize, state: usize) {
    let Some(device) = access::<State, _>(state, |s| s.device) else {
        return;
    };
    access::<Context, _>(ctx, |c| {
        if c.device == device {
            if let Some(owned) = Owned::acquire::<State>(state) {
                c.state = owned;
            }
        }
    });
}
pub unsafe extern "win64" fn wined3d_deferred_context_create(dev: usize, dst: usize) -> i32 {
    let level = wined3d_state_get_feature_level(wined3d_device_get_state(dev));
    if level == 0 || !output::<usize>(dst) {
        return INVALID;
    }
    write(dst, create(Context::new(dev, level, true)));
    S_OK
}
pub unsafe extern "win64" fn wined3d_deferred_context_destroy(ctx: usize) {
    if access::<Context, _>(ctx, |c| c.deferred) == Some(true) {
        release::<Context>(ctx);
    }
}

pub unsafe extern "win64" fn wined3d_device_set_cursor_properties(
    device: usize,
    x_hotspot: u32,
    y_hotspot: u32,
    texture: usize,
    index: u32,
) -> i32 {
    use crate::misc::gdi32;
    let Some(_owner) = Owned::acquire::<Device>(device) else {
        return INVALID;
    };
    let Some(surface) = surface(texture, index) else {
        return INVALID;
    };
    let [w, h, _] = surface.dims;
    if surface.device != device
        || surface.desc.kind != 3
        || surface.desc.format != BGRA
        || !w.is_power_of_two()
        || !h.is_power_of_two()
        || surface.busy
    {
        return INVALID;
    }
    let data = match capture(texture, index, [0, 0, w, h, 0, 1]) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mask = vec![0xffu8; w.div_ceil(16) as usize * 2 * h as usize];
    let hbm_mask = gdi32::CreateBitmap(w as i32, h as i32, 1, 1, mask.as_ptr());
    if hbm_mask == 0 {
        return E_OUTOFMEMORY;
    }
    let hbm_color = gdi32::CreateBitmap(w as i32, h as i32, 1, 32, data.addr() as *const u8);
    let handle = if hbm_color != 0 {
        let handle = cursor::CreateIconIndirect(&cursor::ICONINFO {
            f_icon: 0,
            x_hotspot,
            y_hotspot,
            hbm_mask,
            hbm_color,
        });
        gdi32::DeleteObject(hbm_color);
        handle
    } else {
        0
    };
    gdi32::DeleteObject(hbm_mask);
    if handle == 0 {
        return INVALID;
    }
    let Some((old, visible)) = access::<Device, _>(device, |d| {
        (std::mem::replace(&mut d.cursor, handle), d.cursor_visible)
    }) else {
        cursor::DestroyCursor(handle);
        return INVALID;
    };
    if visible != 0 {
        cursor::SetCursor(handle);
    }
    if old != 0 {
        cursor::DestroyCursor(old);
    }
    S_OK
}
