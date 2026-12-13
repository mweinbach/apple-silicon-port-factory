//! Wine 12 dlls/wined3d/{device,cs,view}.c (LGPL-2.1-or-later).
//! Clears run on the same CPU backing storage used by maps and GDI.
use super::*;

pub(super) fn depth_layout(format: u32) -> Result<(u32, u32, u32, bool), i32> {
    Ok(match format {
        21 | 85 => (16, 0, 0, false),
        22 => (32, 0, 0, false),
        23 => (15, 1, 15, false),
        24 => (24, 0, 0, false),
        25 => (24, 4, 28, false),
        48 => (32, 8, 32, true),
        70 => (32, 0, 0, true),
        75 => (24, 8, 24, false),
        _ => return Err(INVALID),
    })
}
#[derive(Clone, Copy)]
struct Fill {
    value: u128,
    mask: u128,
    size: usize,
}
impl Fill {
    fn color(format: u32, color: Color) -> Result<Self, i32> {
        if layout(format).is_none() || typeless(format) || depth_layout(format).is_ok() {
            log::warn!("wined3d_clear: invalid color clear format {format}");
            return Err(INVALID);
        }
        let Some(codec) = Codec::new(format) else {
            log::warn!("wined3d_clear: unsupported color clear format {format} on NO3D");
            return Err(NOT_AVAILABLE);
        };
        Ok(Self {
            value: codec.encode(color),
            mask: u128::MAX,
            size: codec.size,
        })
    }
    fn depth(format: u32, flags: u32, z: f32, stencil: u32) -> Result<Self, i32> {
        let (depth_bits, stencil_bits, shift, float) = depth_layout(format)?;
        let mut mask = 0;
        let mut value = 0;
        if flags & 2 != 0 {
            mask = (1u128 << depth_bits) - 1;
            value = if float {
                z.to_bits() as u128
            } else {
                (f64::from(z.clamp(0., 1.)) * mask as f64).round_ties_even() as u128
            };
        }
        if flags & 4 != 0 && stencil_bits != 0 {
            let sm = (1u128 << stencil_bits) - 1;
            mask |= sm << shift;
            value |= (stencil as u128 & sm) << shift;
        }
        Ok(Self {
            mask,
            value,
            size: layout(format).ok_or(INVALID)?.bytes as usize,
        })
    }
    unsafe fn region(self, s: &Sub, area: Region) {
        let [x, y, right, bottom, front, back] = area;
        if self.mask == 0 {
            return;
        }
        for z in front..back {
            for j in y..bottom {
                let mut addr = texel(s, self.size, x, j, z);
                for _ in x..right {
                    let old = if self.mask == u128::MAX {
                        0
                    } else {
                        load_texel(addr, self.size)
                    };
                    store_texel(addr, self.size, (old & !self.mask) | self.value);
                    addr += self.size;
                }
            }
        }
    }
}

pub(super) fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let result = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (result[0] < result[2] && result[1] < result[3]).then_some(result)
}

struct Clear {
    owner: Owned,
    pattern: Fill,
    ranges: Vec<(u32, Region)>,
}
impl Clear {
    fn view(info: ViewInfo, pattern: Fill, rectangles: &[Rect]) -> Result<Self, i32> {
        let owner = Owned::acquire::<Resource>(info.resource).ok_or(INVALID)?;
        let ranges = access::<Resource, _>(info.resource, |r| {
            if !r.texture()
                || r.layout.planar
                || r.layout.bw != 1
                || pattern.size != r.layout.bytes as usize
            {
                return Err(INVALID);
            }
            let [_, _, _, _, first, count] = info.desc;
            let (slices, front, back) = if r.desc.kind == 4 {
                (1, first, first + count)
            } else {
                (count, 0, 1)
            };
            let mut ranges = Vec::new();
            if (slices as usize).saturating_mul(rectangles.len()) > 1_048_576 {
                return Err(E_OUTOFMEMORY);
            }
            for layer in 0..slices {
                let index = info.sub + layer * r.levels;
                let s = r.subs.get(index as usize).ok_or(INVALID)?;
                if s.busy() {
                    return Err(SURFACE_BUSY);
                }
                for &rect in rectangles {
                    let Some([x, y, b, c]) = intersect(rect, s.rect()) else {
                        continue;
                    };
                    let region = [x as u32, y as u32, b as u32, c as u32, front, back];
                    if !s.contains(region, r.layout) {
                        return Err(INVALID_RECT);
                    }
                    ranges.push((index, region));
                }
            }
            Ok(ranges)
        })
        .ok_or(INVALID)??;
        Ok(Self {
            owner,
            pattern,
            ranges,
        })
    }
    fn execute(&self) -> i32 {
        access::<Resource, _>(self.owner.key(), |r| {
            for &(index, area) in &self.ranges {
                let Some(s) = r.subs.get(index as usize) else {
                    return INVALID;
                };
                if s.busy() {
                    return SURFACE_BUSY;
                }
                if !s.available(true)
                    || !s.contains(area, r.layout)
                    || self.pattern.size != r.layout.bytes as usize
                {
                    return INVALID;
                }
            }
            for &(index, area) in &self.ranges {
                unsafe {
                    self.pattern.region(&r.subs[index as usize], area);
                }
                r.mark(index, area);
            }
            S_OK
        })
        .unwrap_or(INVALID)
    }
}
pub unsafe extern "win64" fn wined3d_device_context_clear_sysmem_texture(
    ctx: usize,
    texture: usize,
    index: u32,
    rect: usize,
    _flags: u32,
    color: usize,
) -> i32 {
    let Some((device, _)) = context(ctx) else {
        return INVALID;
    };
    let Some(s) = surface(texture, index) else {
        return INVALID;
    };
    if s.device != device || s.desc.kind == 1 {
        return INVALID;
    }
    let area = if rect == 0 {
        s.rect()
    } else if let Some(r) = read::<Rect>(rect) {
        r
    } else {
        return INVALID;
    };
    let area = match s.area(area) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if s.busy {
        return SURFACE_BUSY;
    }
    let Some(c) = read::<Color>(color) else {
        return INVALID;
    };
    let pattern = match Fill::color(s.desc.format, c) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Some(owner) = Owned::acquire::<Resource>(texture) else {
        return INVALID;
    };
    let op = Clear {
        owner,
        pattern,
        ranges: vec![(index, area)],
    };
    submit(ctx, move || op.execute())
}

unsafe fn target_fill(
    info: ViewInfo,
    flags: u32,
    color: usize,
    z: f32,
    stencil: u32,
) -> Result<Fill, i32> {
    if flags & 1 != 0 {
        if flags & 6 != 0 {
            return Err(INVALID);
        }
        Fill::color(info.format, read::<Color>(color).ok_or(INVALID)?)
    } else if flags & 6 != 0 {
        if (flags & 2 != 0 && info.desc[1] & 0x20 != 0)
            || (flags & 4 != 0 && info.desc[1] & 0x40 != 0)
        {
            return Err(INVALID);
        }
        Fill::depth(info.format, flags, z, stencil)
    } else {
        Err(INVALID)
    }
}
pub(super) unsafe extern "win64" fn clear_target(
    ctx: usize,
    view: usize,
    rect: usize,
    flags: u32,
    color: usize,
    z: f32,
    stencil: u32,
) -> i32 {
    if flags == 0 {
        return S_OK;
    }
    let Some((device, _)) = context(ctx) else {
        return INVALID;
    };
    let Some(info) = access::<Target, _>(view, |v| v.info) else {
        return INVALID;
    };
    if info.device != device || info.stride != 0 {
        return INVALID;
    }
    let area = if rect == 0 {
        [0, 0, info.width as i32, info.height as i32]
    } else {
        let Some(r) = read::<Rect>(rect) else {
            return INVALID;
        };
        let Some(s) = surface(info.resource, info.sub) else {
            return INVALID;
        };
        if let Err(hr) = s.area(r) {
            return hr;
        }
        r
    };
    let pattern = match target_fill(info, flags, color, z, stencil) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let op = match Clear::view(info, pattern, &[area]) {
        Ok(v) => v,
        Err(e) => return e,
    };
    submit(ctx, move || op.execute())
}

pub(super) unsafe extern "win64" fn clear_device(
    device: usize,
    count: u32,
    rects: usize,
    flags: u32,
    color: usize,
    z: f32,
    stencil: u32,
) -> i32 {
    let ctx = wined3d_device_get_immediate_context(device);
    if ctx == 0 {
        return INVALID;
    }
    if (count == 0 && rects != 0) || flags == 0 {
        return S_OK;
    }
    let Some(rects) = array::<Rect>(rects, count, 65536) else {
        return INVALID;
    };
    let Some(p) = pipeline(ctx, |p| p.clone()) else {
        return INVALID;
    };
    let depth = p.bindings.get(Slot::DepthView).and_then(|b| b.view);
    let mut views = vec![];
    if flags & 1 != 0 {
        for i in 0..8 {
            if let Some(v) = p.bindings.get(Slot::Target(i)).and_then(|b| b.view) {
                views.push((v, 1));
            }
        }
    }
    if flags & 6 != 0 {
        let Some(v) = depth else { return INVALID };
        if views
            .first()
            .is_some_and(|(t, _)| v.width < t.width || v.height < t.height)
        {
            // Wine leaves both buffers unchanged when the depth surface is too small.
            return S_OK;
        }
        views.push((v, flags & 6));
    }
    let scissor = access::<Rasterizer, _>(p.bindings.handle(Slot::Rasterizer), |r| r.desc[7] != 0)
        .unwrap_or(false);
    let mut operations = vec![];
    for (info, mask) in views {
        let pattern = match target_fill(info, mask, color, z, stencil) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let mut bounds = [0, 0, info.width as i32, info.height as i32];
        if let Some(&[x, y, w, h, _, _]) = p.viewports.first() {
            let Some(r) = intersect(bounds, [x as i32, y as i32, (x + w) as i32, (y + h) as i32])
            else {
                continue;
            };
            bounds = r;
        }
        if scissor {
            let Some(r) = p.scissors.first().and_then(|&s| intersect(bounds, s)) else {
                continue;
            };
            bounds = r;
        }
        let clipped = if rects.is_empty() {
            vec![bounds]
        } else {
            rects.iter().filter_map(|&r| intersect(r, bounds)).collect()
        };
        match Clear::view(info, pattern, &clipped) {
            Ok(v) => operations.push(v),
            Err(e) => return e,
        }
    }
    for op in operations {
        let hr = op.execute();
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

unsafe fn clear_uav(ctx: usize, view: usize, values: usize, float: bool) {
    let Some((device, _)) = context(ctx) else {
        return;
    };
    let Some(info) = access::<Uav, _>(view, |v| v.info).filter(|v| v.device == device) else {
        return;
    };
    let Some(words) = read::<[u32; 4]>(values) else {
        return;
    };
    let Some(codec) = Codec::new(info.format) else {
        log::warn!(
            "wined3d_device_context_clear_uav: rejecting unsupported UAV format {}",
            info.format
        );
        return;
    };
    if float && !codec.normalized() {
        log::warn!(
            "wined3d_device_context_clear_uav_float: rejecting integer UAV format {}",
            info.format
        );
        return;
    }
    let value = if float {
        codec.encode(words.map(f32::from_bits))
    } else {
        codec.encode_uint(words)
    };
    let fill = Fill {
        value,
        mask: u128::MAX,
        size: codec.size,
    };
    if info.stride != 0 {
        let Some(owner) = Owned::acquire::<Resource>(info.resource) else {
            return;
        };
        let start = info.desc[2] * info.stride;
        let bytes = info.desc[3] * info.stride;
        if start as usize % codec.size != 0 || bytes as usize % codec.size != 0 {
            return;
        }
        submit(ctx, move || {
            access::<Resource, _>(owner.key(), |r| {
                let s = &r.subs[0];
                if s.busy() || !s.available(true) || start > s.size || bytes > s.size - start {
                    return INVALID;
                }
                for offset in (start as usize..(start + bytes) as usize).step_by(fill.size) {
                    store_texel(s.addr() + offset, fill.size, fill.value);
                }
                S_OK
            })
            .unwrap_or(INVALID)
        });
    } else {
        let rect = [0, 0, info.width as i32, info.height as i32];
        if let Ok(op) = Clear::view(info, fill, &[rect]) {
            submit(ctx, move || op.execute());
        }
    }
}
pub unsafe extern "win64" fn wined3d_device_context_clear_uav_float(
    ctx: usize,
    view: usize,
    values: usize,
) {
    clear_uav(ctx, view, values, true)
}
pub unsafe extern "win64" fn wined3d_device_context_clear_uav_uint(
    ctx: usize,
    view: usize,
    values: usize,
) {
    clear_uav(ctx, view, values, false)
}
