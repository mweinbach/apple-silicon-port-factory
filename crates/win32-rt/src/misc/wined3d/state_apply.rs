//! Application of Wine 12 legacy state blocks to native context bindings.
//! See dlls/wined3d/{device,stateblock}.c (LGPL-2.1-or-later).
use super::*;
use std::sync::Arc;

const CONFLICTING_STATE: i32 = 0x88760821u32 as i32;
const UNSUPPORTED_FILTER: i32 = 0x88760822u32 as i32;

pub unsafe extern "win64" fn wined3d_device_validate_device(
    device: usize,
    state: usize,
    passes: usize,
) -> i32 {
    let ctx = wined3d_device_get_immediate_context(device);
    if ctx == 0 || !output::<u32>(passes) || !valid(state, std::mem::size_of::<BlockState>(), false)
    {
        return INVALID;
    }
    let Some(samplers) =
        read::<[[u32; 14]; 20]>(state + std::mem::offset_of!(BlockState, samplers))
    else {
        return INVALID;
    };
    let Some(textures) = read::<[usize; 20]>(state + std::mem::offset_of!(BlockState, textures))
    else {
        return INVALID;
    };
    for (s, texture) in samplers.into_iter().zip(textures) {
        if s[5] == 0 || s[6] == 0 {
            return UNSUPPORTED_FILTER;
        }
        if texture == 0 {
            continue;
        }
        let Some(format) = access::<Resource, _>(texture, |r| {
            (r.device == device && r.texture()).then_some(r.desc.format)
        })
        .flatten() else {
            return INVALID;
        };
        if !Codec::new(format).is_some_and(Codec::normalized)
            && (s[5] != 1 || s[6] != 1 || s[7] > 1)
        {
            return E_FAIL;
        }
    }
    let Some(rs) = read::<[u32; 210]>(state + std::mem::offset_of!(BlockState, rs)) else {
        return INVALID;
    };
    if rs[7] != 0 || rs[14] != 0 || rs[52] != 0 {
        let conflict = pipeline(ctx, |p| {
            let color = p.bindings.get(Slot::Target(0)).and_then(|b| b.view);
            let depth = p.bindings.get(Slot::DepthView).and_then(|b| b.view);
            matches!((color,depth),(Some(c),Some(d)) if d.width<c.width||d.height<c.height)
        });
        if conflict == Some(true) {
            return CONFLICTING_STATE;
        }
    }
    write(passes, 1u32);
    S_OK
}

fn argb(value: u32) -> Color {
    let [b, g, r, a] = value.to_le_bytes();
    [r, g, b, a].map(|v| f32::from(v) / 255.)
}
fn legacy_sampler(s: [u32; 14]) -> [u32; 18] {
    let [r, g, b, a] = argb(s[4]).map(f32::to_bits);
    let max_aniso = if s[5] == 3 || s[6] == 3 {
        s[10].max(1)
    } else {
        1
    };
    [
        s[1],
        s[2],
        s[3],
        r,
        g,
        b,
        a,
        s[5].clamp(1, 2),
        s[6].clamp(1, 2),
        s[7].min(2),
        s[8],
        0,
        f32::MAX.to_bits(),
        s[9],
        max_aniso,
        0,
        8,
        u32::from(s[11] != 0),
    ]
}
fn install<const N: usize>(p: &mut Pipeline, device: usize, slot: Slot, desc: [u32; N]) {
    let old = p.bindings.handle(slot);
    if access::<Fixed<N>, _>(old, |v| v.desc == desc) == Some(true) {
        return;
    }
    let owner = Fixed::owned(device, desc);
    if let Some(binding) = Binding::checked(device, slot, owner.key()) {
        p.bindings.set(slot, binding);
    }
}
fn raster(p: &mut Pipeline, device: usize, s: &BlockState) {
    let rs = &s.rs;
    install(
        p,
        device,
        Slot::Rasterizer,
        [rs[8], rs[22], 0, rs[195], 0, rs[175], 1, rs[174], rs[176]],
    );
}
fn blend(p: &mut Pipeline, device: usize, s: &BlockState) {
    let rs = &s.rs;
    let mut desc = [0u32; 66];
    desc[0] = s.alpha as u32;
    desc[1] = u32::from(rs[190] != rs[168] || rs[191] != rs[168] || rs[192] != rs[168]);
    let rgb = [rs[19], rs[20], rs[171]];
    let alpha = if rs[206] != 0 {
        [rs[207], rs[208], rs[209]]
    } else {
        rgb
    };
    for i in 0..8 {
        let idx = 2 + i * 8;
        desc[idx] = rs[27];
        desc[idx + 1..idx + 4].copy_from_slice(&rgb);
        desc[idx + 4..idx + 7].copy_from_slice(&alpha);
        desc[idx + 7] = match i {
            1..=3 => rs[189 + i],
            _ => rs[168],
        };
    }
    install(p, device, Slot::Blend, desc);
    p.factor = argb(rs[193]);
    p.mask = rs[162];
}
fn depth(p: &mut Pipeline, device: usize, s: &BlockState) {
    let rs = &s.rs;
    let mut desc = [0u32; 14];
    desc[..6].copy_from_slice(&[rs[7], rs[14], rs[23], rs[52], rs[58], rs[59]]);
    desc[6..10].copy_from_slice(&rs[53..57]);
    desc[10..14].copy_from_slice(if rs[185] != 0 {
        &rs[186..190]
    } else {
        &rs[53..57]
    });
    install(p, device, Slot::DepthStencil, desc);
    p.stencil = rs[57];
}

unsafe fn apply_block(block: usize, device: usize, clear_only: bool) {
    let ctx = wined3d_device_get_immediate_context(device);
    if ctx == 0 {
        return;
    }
    let Some(Some(snapshot)) = access::<Block, _>(block, |b| {
        if b.device != device {
            return None;
        }
        let result = b.snapshot();
        if !clear_only {
            b.clean();
        }
        Some(result)
    }) else {
        return;
    };
    let state = &snapshot.data;
    let mut viewport = false;
    let mut scissor = false;
    let mut raster_dirty = false;
    let mut blend_dirty = false;
    let mut depth_dirty = false;
    let mut sampler_dirty = [false; 20];
    let mut streams = [false; 16];
    let mut updates = Vec::new();
    for field in &snapshot.fields {
        let binding = match *field {
            Field::Viewport => {
                viewport = true;
                None
            }
            Field::Scissor => {
                scissor = true;
                None
            }
            Field::Render(i) => {
                raster_dirty |= matches!(i, 8 | 22 | 174..=176 | 195);
                blend_dirty |= matches!(i,19|20|27|162|168|171|190..=193|206..=209);
                depth_dirty |= matches!(i,7|14|23|52..=59|185..=189);
                None
            }
            _ if clear_only => None,
            Field::Alpha => {
                blend_dirty = true;
                None
            }
            Field::Sampler(i, _) => {
                sampler_dirty[i] = true;
                None
            }
            Field::Source(i) | Field::Frequency(i) => {
                streams[i] = true;
                None
            }
            Field::Decl => Some((Slot::Declaration, state.declaration)),
            Field::Vs => Some((Slot::Shader(1), state.vs)),
            Field::Ps => Some((Slot::Shader(0), state.ps)),
            Field::Indices => Some((Slot::Index, state.index)),
            Field::Texture(i) => {
                let (stage, idx) = if i < 16 { (0, i) } else { (1, i - 16) };
                let srv = wined3d_texture_acquire_identity_srv(state.textures[i]);
                Some((Slot::ResourceView(stage, idx as u32), srv))
            }
            _ => None,
        };
        if let Some((slot, handle)) = binding {
            if let Some(mut b) = Binding::checked(device, slot, handle) {
                if slot == Slot::Index {
                    b.args[0] = state.format;
                }
                updates.push((slot, b));
            }
        }
    }
    for (i, &changed) in streams.iter().enumerate() {
        if !changed {
            continue;
        }
        let stream = state.streams[i];
        let slot = Slot::Stream(i as u32);
        if let Some(mut b) = Binding::checked(device, slot, stream.buffer) {
            b.args = [stream.offset, stream.stride, stream.frequency, stream.flags];
            updates.push((slot, b));
        }
    }
    let lights = snapshot.active_lights();
    let state: Arc<BlockState> = snapshot.data.into();
    pipeline(ctx, |p| {
        if viewport {
            p.viewports = vec![state.viewport];
        }
        if scissor {
            p.scissors = vec![state.scissor];
        }
        if raster_dirty {
            raster(p, device, &state);
        }
        if clear_only {
            return;
        }
        if blend_dirty {
            blend(p, device, &state);
        }
        if depth_dirty {
            depth(p, device, &state);
        }
        for (i, &changed) in sampler_dirty.iter().enumerate() {
            if !changed {
                continue;
            }
            let (stage, idx) = if i < 16 { (0, i) } else { (1, i - 16) };
            install(
                p,
                device,
                Slot::Sampler(stage, idx as u32),
                legacy_sampler(state.samplers[i]),
            );
        }
        for (slot, b) in updates {
            p.bindings.set(slot, b);
        }
        // Fixed-function numeric state. All object handles used for execution
        // must be obtained through retained bindings, never this guest record.
        p.legacy = Some(state);
        p.lights = lights;
    });
}
pub unsafe extern "win64" fn wined3d_device_apply_stateblock(device: usize, block: usize) {
    apply_block(block, device, false)
}
pub unsafe extern "win64" fn wined3d_stateblock_apply_clear_state(block: usize, device: usize) {
    apply_block(block, device, true)
}
