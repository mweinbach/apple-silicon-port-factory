//! Context state and view conflicts, following Wine 12
//! dlls/wined3d/{device.c,wined3d_private.h} (LGPL-2.1-or-later).
//! Prepare whole batches before publication. Getters return borrowed handles.
use super::*;
use std::collections::HashMap;
use std::sync::Arc;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Stream {
    pub buffer: usize,
    pub offset: u32,
    pub stride: u32,
    pub frequency: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Range {
    pub buffer: usize,
    pub offset: u32,
    pub size: u32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Slot {
    Declaration,
    Index,
    Stream(u32),
    Output(u32),
    Constant(u32, u32),
    Blend,
    DepthStencil,
    Rasterizer,
    Predicate,
    Shader(u32),
    Sampler(u32, u32),
    ResourceView(u32, u32),
    Unordered(u32, u32),
    Target(u32),
    DepthView,
}
#[derive(Clone, Default)]
pub(super) struct Binding {
    pub handle: usize,
    pub args: [u32; 4],
    pub view: Option<ViewInfo>,
    _owner: Option<Owned>,
}
impl Binding {
    pub fn checked(device: usize, slot: Slot, handle: usize) -> Option<Self> {
        if handle == 0 {
            return Some(Self::default());
        }
        let mut view = None;
        let owner = match slot {
            Slot::Declaration => hold::<Declaration>(handle, |d| d.device == device)?,
            Slot::Index | Slot::Stream(_) | Slot::Output(_) | Slot::Constant(..) => {
                hold::<Resource>(handle, |r| r.device == device && !r.texture())?
            }
            Slot::Blend => hold::<Blend>(handle, |s| s.device == device)?,
            Slot::DepthStencil => hold::<DepthStencil>(handle, |s| s.device == device)?,
            Slot::Rasterizer => hold::<Rasterizer>(handle, |s| s.device == device)?,
            Slot::Predicate => hold::<Query>(handle, |s| s.device == device)?,
            Slot::Shader(kind) => hold::<Shader>(handle, |s| s.device == device && s.kind == kind)?,
            Slot::Sampler(..) => hold::<Sampler>(handle, |s| s.device == device)?,
            Slot::ResourceView(..) => {
                let owner = hold_srv(handle)?;
                view = Some(access::<Srv, _>(handle, |s| s.info).filter(|v| v.device == device)?);
                owner
            }
            Slot::Unordered(..) => {
                let owner = Owned::acquire::<Uav>(handle)?;
                view = Some(access::<Uav, _>(handle, |s| s.info).filter(|v| v.device == device)?);
                owner
            }
            Slot::Target(_) | Slot::DepthView => {
                let owner = Owned::acquire::<Target>(handle)?;
                let info =
                    access::<Target, _>(handle, |s| s.info).filter(|v| v.device == device)?;
                let flag = if slot == Slot::DepthView { 0x40 } else { 0x20 };
                if !access::<Resource, _>(info.resource, |r| r.desc.bind & flag != 0)? {
                    return None;
                }
                view = Some(info);
                owner
            }
        };
        Some(Self {
            handle,
            args: [0; 4],
            view,
            _owner: Some(owner),
        })
    }
}
fn hold<T: Send + 'static>(handle: usize, check: impl FnOnce(&T) -> bool) -> Option<Owned> {
    let owner = Owned::acquire::<T>(handle)?;
    access::<T, _>(handle, |v| check(v))?.then_some(owner)
}

#[derive(Default, Clone)]
pub(super) struct Bindings(HashMap<Slot, Binding>);

fn conflict(slot: Slot, output: Option<ViewInfo>, input: Option<ViewInfo>) -> bool {
    let (Some(out), Some(src)) = (output, input) else {
        return false;
    };
    if out.resource != src.resource {
        return false;
    }
    match slot {
        Slot::DepthView => {
            let read_only = if matches!(src.format, 50 | 77) {
                0x40
            } else {
                0x20
            };
            out.desc[1] & read_only == 0
        }
        Slot::Target(_) => {
            out.all
                || src.all
                || (out.sub >= src.desc[2]
                    && out.sub - src.desc[2] < src.desc[3]
                    && out.desc[5] >= src.desc[4])
        }
        _ => false,
    }
}
impl Bindings {
    pub fn set(&mut self, slot: Slot, binding: Binding) {
        if binding.handle != 0 {
            if matches!(slot, Slot::ResourceView(..))
                && self
                    .0
                    .iter()
                    .any(|(&k, v)| conflict(k, v.view, binding.view))
            {
                self.0.remove(&slot);
                return;
            }
            if matches!(slot, Slot::Target(_) | Slot::DepthView) {
                self.0.retain(|&k, v| {
                    !matches!(k, Slot::ResourceView(..)) || !conflict(slot, binding.view, v.view)
                });
            }
        }
        self.0.insert(slot, binding);
    }
    pub fn get(&self, slot: Slot) -> Option<&Binding> {
        self.0.get(&slot)
    }
    pub fn handle(&self, slot: Slot) -> usize {
        self.get(slot).map_or(0, |b| b.handle)
    }
    pub fn args(&self, slot: Slot) -> [u32; 4] {
        self.get(slot).map_or([0; 4], |b| b.args)
    }
}
fn get(ctx: usize, slot: Slot) -> usize {
    pipeline(ctx, |p| p.bindings.handle(slot)).unwrap_or(0)
}
fn set(ctx: usize, slot: Slot, handle: usize, f: impl FnOnce(&mut Pipeline, &mut Binding)) -> i32 {
    let Some((device, _)) = context(ctx) else {
        return INVALID;
    };
    let Some(mut binding) = Binding::checked(device, slot, handle) else {
        return INVALID;
    };
    pipeline(ctx, |p| {
        f(p, &mut binding);
        p.bindings.set(slot, binding);
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_device_context_get_vertex_declaration(ctx: usize) -> usize {
    get(ctx, Slot::Declaration)
}
pub unsafe extern "win64" fn wined3d_device_context_set_vertex_declaration(
    ctx: usize,
    decl: usize,
) {
    set(ctx, Slot::Declaration, decl, |_, _| {});
}
pub unsafe extern "win64" fn wined3d_device_context_get_shader(ctx: usize, kind: u32) -> usize {
    get(ctx, Slot::Shader(kind))
}
pub unsafe extern "win64" fn wined3d_device_context_set_shader(
    ctx: usize,
    kind: u32,
    shader: usize,
) {
    if kind < 6 {
        set(ctx, Slot::Shader(kind), shader, |_, _| {});
    }
}
pub unsafe extern "win64" fn wined3d_device_context_get_rasterizer_state(ctx: usize) -> usize {
    get(ctx, Slot::Rasterizer)
}
pub unsafe extern "win64" fn wined3d_device_context_set_rasterizer_state(ctx: usize, state: usize) {
    set(ctx, Slot::Rasterizer, state, |_, _| {});
}
pub unsafe extern "win64" fn wined3d_device_context_get_blend_state(
    ctx: usize,
    factor: usize,
    mask: usize,
) -> usize {
    pipeline(ctx, |p| {
        write(factor, p.factor);
        write(mask, p.mask);
        p.bindings.handle(Slot::Blend)
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_context_set_blend_state(
    ctx: usize,
    state: usize,
    factor: usize,
    mask: u32,
) {
    let Some(value) = read::<[f32; 4]>(factor) else {
        return;
    };
    set(ctx, Slot::Blend, state, |p, _| {
        p.factor = value;
        p.mask = mask;
    });
}
pub unsafe extern "win64" fn wined3d_device_context_get_depth_stencil_state(
    ctx: usize,
    stencil: usize,
) -> usize {
    pipeline(ctx, |p| {
        write(stencil, p.stencil);
        p.bindings.handle(Slot::DepthStencil)
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_context_set_depth_stencil_state(
    ctx: usize,
    state: usize,
    stencil: u32,
) {
    set(ctx, Slot::DepthStencil, state, |p, _| p.stencil = stencil);
}
pub unsafe extern "win64" fn wined3d_device_context_get_predication(
    ctx: usize,
    value: usize,
) -> usize {
    pipeline(ctx, |p| {
        write(value, p.pred_value);
        p.bindings.handle(Slot::Predicate)
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_context_set_predication(
    ctx: usize,
    predicate: usize,
    value: i32,
) {
    set(ctx, Slot::Predicate, predicate, |p, _| p.pred_value = value);
}
pub unsafe extern "win64" fn wined3d_device_context_get_index_buffer(
    ctx: usize,
    format: usize,
    offset: usize,
) -> usize {
    pipeline(ctx, |p| {
        let args = p.bindings.args(Slot::Index);
        write(format, args[0]);
        write(offset, args[1]);
        p.bindings.handle(Slot::Index)
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_context_set_index_buffer(
    ctx: usize,
    buffer: usize,
    format: u32,
    offset: u32,
) {
    set(ctx, Slot::Index, buffer, |_, b| {
        b.args = [format, offset, 0, 0]
    });
}
pub unsafe extern "win64" fn wined3d_device_context_get_stream_source(
    ctx: usize,
    idx: u32,
    buffer: usize,
    offset: usize,
    stride: usize,
) -> i32 {
    if idx >= 16
        || !output::<usize>(buffer)
        || !output::<u32>(stride)
        || (offset != 0 && !output::<u32>(offset))
    {
        return INVALID;
    }
    pipeline(ctx, |p| {
        let slot = Slot::Stream(idx);
        let args = p.bindings.args(slot);
        write(buffer, p.bindings.handle(slot));
        write(offset, args[0]);
        write(stride, args[1]);
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_device_context_set_stream_sources(
    ctx: usize,
    start: u32,
    count: u32,
    streams: usize,
) -> i32 {
    if start >= 16 {
        return INVALID;
    }
    let Some((device, _)) = context(ctx) else {
        return INVALID;
    };
    let Some(streams) = array::<Stream>(streams, count.min(16 - start), 16) else {
        return INVALID;
    };
    let mut bindings = vec![];
    for (i, s) in streams.into_iter().enumerate() {
        if s.offset & 3 != 0 {
            return INVALID;
        }
        let slot = Slot::Stream(start + i as u32);
        let Some(mut b) = Binding::checked(device, slot, s.buffer) else {
            return INVALID;
        };
        b.args = [s.offset, s.stride, s.frequency, s.flags];
        bindings.push((slot, b));
    }
    apply(ctx, bindings)
}
fn apply(ctx: usize, bindings: Vec<(Slot, Binding)>) -> i32 {
    pipeline(ctx, |p| {
        for (slot, b) in bindings {
            p.bindings.set(slot, b);
        }
        S_OK
    })
    .unwrap_or(INVALID)
}

pub unsafe extern "win64" fn wined3d_device_context_get_stream_output(
    ctx: usize,
    idx: u32,
    offset: usize,
) -> usize {
    if idx >= 4 {
        return 0;
    }
    pipeline(ctx, |p| {
        let slot = Slot::Output(idx);
        write(offset, p.bindings.args(slot)[0]);
        p.bindings.handle(slot)
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_device_context_set_stream_outputs(ctx: usize, outputs: usize) {
    let Some((device, _)) = context(ctx) else {
        return;
    };
    let mut bindings = vec![];
    // Native stream output has a 4-byte tail padding. Do not read it.
    for idx in 0..4u32 {
        let Some(addr) = outputs.checked_add(idx as usize * 16) else {
            return;
        };
        let Some(buffer) = read::<usize>(addr) else {
            return;
        };
        let Some(offset) = read::<u32>(addr + 8) else {
            return;
        };
        let slot = Slot::Output(idx);
        let Some(mut b) = Binding::checked(device, slot, buffer) else {
            return;
        };
        b.args[0] = offset;
        bindings.push((slot, b));
    }
    apply(ctx, bindings);
}
pub unsafe extern "win64" fn wined3d_device_context_get_constant_buffer(
    ctx: usize,
    stage: u32,
    idx: u32,
    output: usize,
) {
    if stage >= 6 || idx >= 15 {
        return;
    }
    pipeline(ctx, |p| {
        let slot = Slot::Constant(stage, idx);
        let args = p.bindings.get(slot).map_or([0, 65536, 0, 0], |b| b.args);
        write(
            output,
            Range {
                buffer: p.bindings.handle(slot),
                offset: args[0],
                size: args[1],
            },
        );
    });
}
pub unsafe extern "win64" fn wined3d_device_context_set_constant_buffers(
    ctx: usize,
    stage: u32,
    start: u32,
    count: u32,
    buffers: usize,
) {
    if stage >= 6 || start >= 15 || count > 15 - start {
        return;
    }
    let Some((device, _)) = context(ctx) else {
        return;
    };
    let Some(ranges) = array::<Range>(buffers, count, 15) else {
        return;
    };
    let mut bindings = vec![];
    for (i, s) in ranges.into_iter().enumerate() {
        let slot = Slot::Constant(stage, start + i as u32);
        let Some(mut b) = Binding::checked(device, slot, s.buffer) else {
            return;
        };
        b.args = [s.offset, s.size, 0, 0];
        bindings.push((slot, b));
    }
    apply(ctx, bindings);
}

unsafe fn prepare_handles(
    ctx: usize,
    start: u32,
    count: u32,
    limit: u32,
    handles: usize,
    slot: impl Fn(u32) -> Slot,
) -> Option<Vec<(Slot, Binding)>> {
    if start >= limit || count > limit - start {
        return None;
    }
    let (device, _) = context(ctx)?;
    array::<usize>(handles, count, limit)?
        .into_iter()
        .enumerate()
        .map(|(i, h)| {
            let key = slot(start + i as u32);
            Some((key, Binding::checked(device, key, h)?))
        })
        .collect()
}
pub unsafe extern "win64" fn wined3d_device_context_get_sampler(
    ctx: usize,
    stage: u32,
    idx: u32,
) -> usize {
    get(ctx, Slot::Sampler(stage, idx))
}
pub unsafe extern "win64" fn wined3d_device_context_set_samplers(
    ctx: usize,
    stage: u32,
    start: u32,
    count: u32,
    handles: usize,
) {
    if stage >= 6 {
        return;
    }
    if let Some(batch) =
        prepare_handles(ctx, start, count, 16, handles, |i| Slot::Sampler(stage, i))
    {
        apply(ctx, batch);
    }
}
pub unsafe extern "win64" fn wined3d_device_context_get_shader_resource_view(
    ctx: usize,
    stage: u32,
    idx: u32,
) -> usize {
    get(ctx, Slot::ResourceView(stage, idx))
}
pub unsafe extern "win64" fn wined3d_device_context_set_shader_resource_views(
    ctx: usize,
    stage: u32,
    start: u32,
    count: u32,
    views: usize,
) {
    if stage >= 6 {
        return;
    }
    if let Some(batch) = prepare_handles(ctx, start, count, 128, views, |i| {
        Slot::ResourceView(stage, i)
    }) {
        apply(ctx, batch);
    }
}
pub unsafe extern "win64" fn wined3d_device_context_get_unordered_access_view(
    ctx: usize,
    pipe: u32,
    idx: u32,
) -> usize {
    get(ctx, Slot::Unordered(pipe, idx))
}
pub unsafe extern "win64" fn wined3d_device_context_set_unordered_access_views(
    ctx: usize,
    pipe: u32,
    start: u32,
    count: u32,
    views: usize,
    counts: usize,
) {
    if pipe >= 2 {
        return;
    }
    let Some(batch) = prepare_handles(ctx, start, count, 8, views, |i| Slot::Unordered(pipe, i))
    else {
        return;
    };
    if counts != 0 {
        let Some(values) = array::<u32>(counts, count, 8) else {
            return;
        };
        let Some((_, deferred)) = context(ctx) else {
            return;
        };
        for ((_, view), n) in batch.iter().zip(values) {
            if view.handle == 0 || n == u32::MAX {
                continue;
            }
            let Some(hold) = Owned::acquire::<Uav>(view.handle) else {
                return;
            };
            let reset = move || {
                access::<Uav, _>(hold.key(), |v| {
                    if v.counter.is_some() {
                        v.counter = Some(n);
                    }
                    S_OK
                })
                .unwrap_or(INVALID)
            };
            if deferred {
                enqueue(ctx, Arc::new(reset));
            } else {
                reset();
            }
        }
    }
    apply(ctx, batch);
}
pub unsafe extern "win64" fn wined3d_device_context_get_depth_stencil_view(ctx: usize) -> usize {
    get(ctx, Slot::DepthView)
}
pub unsafe extern "win64" fn wined3d_device_context_set_depth_stencil_view(
    ctx: usize,
    view: usize,
) -> i32 {
    set(ctx, Slot::DepthView, view, |_, _| {})
}
pub unsafe extern "win64" fn wined3d_device_context_get_rendertarget_view(
    ctx: usize,
    idx: u32,
) -> usize {
    get(ctx, Slot::Target(idx))
}
pub unsafe extern "win64" fn wined3d_device_context_set_rendertarget_views(
    ctx: usize,
    start: u32,
    count: u32,
    views: usize,
    viewport: i32,
) -> i32 {
    let Some(batch) = prepare_handles(
        ctx,
        start,
        count.min(8u32.saturating_sub(start)),
        8,
        views,
        Slot::Target,
    ) else {
        return INVALID;
    };
    pipeline(ctx, |p| {
        if start == 0 && viewport != 0 {
            let Some(v) = batch.first().and_then(|(_, b)| b.view) else {
                return INVALID;
            };
            p.viewports = vec![[0., 0., v.width as f32, v.height as f32, 0., 1.]];
            p.scissors = vec![[0, 0, v.width as i32, v.height as i32]];
        }
        for (slot, b) in batch {
            p.bindings.set(slot, b);
        }
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_device_context_set_render_targets_and_unordered_access_views(
    ctx: usize,
    target_count: u32,
    targets: usize,
    depth: usize,
    uav_count: u32,
    uavs: usize,
    counts: usize,
) {
    if target_count != u32::MAX {
        let Some((device, _)) = context(ctx) else {
            return;
        };
        let Some(mut batch) =
            prepare_handles(ctx, 0, target_count.min(8), 8, targets, Slot::Target)
        else {
            return;
        };
        let Some(dsv) = Binding::checked(device, Slot::DepthView, depth) else {
            return;
        };
        batch.push((Slot::DepthView, dsv));
        if apply(ctx, batch) != S_OK {
            return;
        }
    }
    if uav_count != u32::MAX {
        wined3d_device_context_set_unordered_access_views(ctx, 0, 0, uav_count, uavs, counts);
    }
}
