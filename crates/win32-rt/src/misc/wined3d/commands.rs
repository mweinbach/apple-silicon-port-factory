//! Wine 12 dlls/wined3d/{device,cs,stateblock}.c (LGPL-2.1-or-later).
//! Immediate CPU transfers finish before returning. Deferred transfers retain
//! their destinations and own any caller-provided bytes until list destruction.
use super::*;
use std::sync::{
    atomic::{fence, Ordering},
    Arc,
};

pub(super) type Command = Arc<dyn Fn() -> i32 + Send + Sync>;
struct List {
    device: usize,
    commands: Vec<Command>,
}

pub(super) fn context(ctx: usize) -> Option<(usize, bool)> {
    access::<Context, _>(ctx, |c| (c.device, c.deferred)).filter(|(dev, _)| is::<Device>(*dev))
}
pub(super) fn pipeline<R>(ctx: usize, f: impl FnOnce(&mut Pipeline) -> R) -> Option<R> {
    let state = access::<Context, _>(ctx, |c| c.state.clone())?;
    access::<State, _>(state.key(), |s| f(&mut s.pipeline))
}
pub(super) fn enqueue(ctx: usize, cmd: Command) -> i32 {
    access::<Context, _>(ctx, |c| {
        if !c.deferred {
            return INVALID;
        }
        c.commands.push(cmd);
        S_OK
    })
    .unwrap_or(INVALID)
}

#[derive(Clone)]
pub(super) struct Pipeline {
    pub bindings: Bindings,
    pub legacy: Option<Arc<BlockState>>,
    pub lights: Vec<LightData>,
    pub topology: u32,
    pub patch: u32,
    pub viewports: Vec<[f32; 6]>,
    pub scissors: Vec<Rect>,
    pub factor: [f32; 4],
    pub mask: u32,
    pub stencil: u32,
    pub pred_value: i32,
}
impl Default for Pipeline {
    fn default() -> Self {
        Self {
            bindings: Bindings::default(),
            legacy: None,
            lights: Vec::new(),
            topology: 0,
            patch: 0,
            viewports: vec![],
            scissors: vec![],
            factor: [1.0; 4],
            mask: u32::MAX,
            stencil: 0,
            pred_value: 0,
        }
    }
}

pub unsafe extern "win64" fn wined3d_device_context_get_primitive_type(
    ctx: usize,
    topology: usize,
    patch: usize,
) {
    pipeline(ctx, |p| {
        write(topology, p.topology);
        write(patch, p.patch);
    });
}
pub unsafe extern "win64" fn wined3d_device_context_set_primitive_type(
    ctx: usize,
    topology: u32,
    patch: u32,
) {
    pipeline(ctx, |p| {
        p.topology = topology;
        p.patch = patch;
    });
}

unsafe fn report_array<T: Copy>(count: usize, values: usize, items: &[T]) {
    let limit = if count == 0 {
        1
    } else {
        if !output::<u32>(count) {
            return;
        }
        read::<u32>(count).unwrap_or(0) as usize
    };
    if values != 0 && !store(values, &items[..items.len().min(limit)]) {
        return;
    }
    write(count, items.len() as u32);
}
pub unsafe extern "win64" fn wined3d_device_context_get_viewports(
    ctx: usize,
    count: usize,
    values: usize,
) {
    pipeline(ctx, |p| report_array(count, values, &p.viewports));
}
pub unsafe extern "win64" fn wined3d_device_context_set_viewports(
    ctx: usize,
    count: u32,
    values: usize,
) {
    if let Some(v) = array::<[f32; 6]>(values, count, 16) {
        pipeline(ctx, |p| p.viewports = v);
    }
}
pub unsafe extern "win64" fn wined3d_device_context_get_scissor_rects(
    ctx: usize,
    count: usize,
    values: usize,
) {
    pipeline(ctx, |p| report_array(count, values, &p.scissors));
}
pub unsafe extern "win64" fn wined3d_device_context_set_scissor_rects(
    ctx: usize,
    count: u32,
    values: usize,
) {
    if let Some(v) = array::<Rect>(values, count, 16) {
        pipeline(ctx, |p| p.scissors = v);
    }
}
pub unsafe extern "win64" fn wined3d_device_context_reset_state(ctx: usize) {
    pipeline(ctx, |p| *p = Pipeline::default());
}
pub unsafe extern "win64" fn wined3d_deferred_context_record_command_list(
    ctx: usize,
    restore: u8,
    dst: usize,
) -> i32 {
    if !output::<usize>(dst) {
        return INVALID;
    }
    let Some(Some(list)) = access::<Context, _>(ctx, |c| {
        if !c.deferred || !c.maps.is_empty() {
            return None;
        }
        Some(List {
            device: c.device,
            commands: std::mem::take(&mut c.commands),
        })
    }) else {
        return INVALID;
    };
    if restore == 0 {
        wined3d_device_context_reset_state(ctx);
    }
    write(dst, create(list));
    S_OK
}
// names: wined3d_command_list_incref wined3d_command_list_decref
ref_pair!(
    List,
    wined3d_command_list_incref,
    wined3d_command_list_decref
);
pub unsafe extern "win64" fn wined3d_device_context_execute_command_list(
    ctx: usize,
    list: usize,
    restore: u8,
) {
    let Some((device, deferred)) = context(ctx) else {
        return;
    };
    let Some((owner, commands)) = access::<List, _>(list, |l| (l.device, l.commands.clone()))
    else {
        return;
    };
    if device != owner {
        return;
    }
    if deferred {
        access::<Context, _>(ctx, |c| c.commands.extend(commands));
    } else {
        for (idx, cmd) in commands.into_iter().enumerate() {
            let hr = cmd();
            if hr < 0 {
                log::warn!(
                    "wined3d_device_context_execute_command_list: recorded command #{idx} failed ({hr:#x})"
                );
            }
        }
    }
    if restore == 0 {
        wined3d_device_context_reset_state(ctx);
    }
}
pub unsafe extern "win64" fn wined3d_device_context_flush(ctx: usize) {
    if let Some((_, deferred)) = context(ctx) {
        if deferred {
            enqueue(
                ctx,
                Arc::new(|| {
                    fence(Ordering::SeqCst);
                    S_OK
                }),
            );
        } else {
            fence(Ordering::SeqCst);
        }
    }
}
pub unsafe extern "win64" fn wined3d_device_context_flush_mapped_buffer(ctx: usize, buffer: usize) {
    if let Some((dev, false)) = context(ctx) {
        if resource_for(dev, buffer, Some(false)) {
            fence(Ordering::Release);
        }
    }
}
