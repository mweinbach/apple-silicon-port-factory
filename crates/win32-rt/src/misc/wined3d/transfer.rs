//! Checked CPU transfer commands. Based on Wine 12 dlls/wined3d/
//! {device,resource,cs}.c (LGPL-2.1-or-later). Deferred updates capture
//! client memory now. Resource copies read the source when the list runs.
use super::*;
use std::sync::Arc;

pub(super) fn submit(ctx: usize, cmd: impl Fn() -> i32 + Send + Sync + 'static) -> i32 {
    match context(ctx) {
        Some((_, true)) => enqueue(ctx, Arc::new(cmd)),
        Some((_, false)) => cmd(),
        None => INVALID,
    }
}

#[derive(Clone, Copy)]
pub(super) struct Surface {
    pub device: usize,
    pub desc: Desc,
    pub layout: Layout,
    pub dims: [u32; 3],
    pub busy: bool,
}
impl Surface {
    pub fn rect(self) -> Rect {
        [0, 0, self.dims[0] as i32, self.dims[1] as i32]
    }
    pub fn area(self, rect: Rect) -> Result<Region, i32> {
        let [x, y, r, b] = rect;
        if x < 0 || y < 0 || r <= x || b <= y || r as u32 > self.dims[0] || b as u32 > self.dims[1]
        {
            return Err(INVALID_RECT);
        }
        let area = [x as u32, y as u32, r as u32, b as u32, 0, 1];
        let (w, h) = if self.layout.planar {
            (2, 2)
        } else {
            (self.layout.bw, self.layout.bh)
        };
        if area[0] % w != 0
            || area[1] % h != 0
            || (area[2] != self.dims[0] && area[2] % w != 0)
            || (area[3] != self.dims[1] && area[3] % h != 0)
        {
            return Err(INVALID);
        }
        Ok(area)
    }
}
pub(super) fn surface(handle: usize, index: u32) -> Option<Surface> {
    access::<Resource, _>(handle, |r| {
        let sub = r.subs.get(index as usize)?;
        Some(Surface {
            device: r.device,
            desc: r.desc,
            layout: r.layout,
            dims: sub.dims,
            busy: sub.busy(),
        })
    })
    .flatten()
}

/// A tight snapshot never includes source pitch padding.
pub(super) unsafe fn snapshot(layout: Layout, area: Region, src: Initial) -> Result<Sub, i32> {
    let [x, y, r, b, z, k] = area;
    let dims = [r - x, b - y, k - z];
    let (row, slice) = layout.pitches(dims[0], dims[1], 1).ok_or(INVALID)?;
    let size = slice.checked_mul(dims[2]).ok_or(E_OUTOFMEMORY)?;
    let sub = Sub {
        dims,
        row,
        slice,
        size,
        storage: Storage::new(size)?,
        offset: 0,
        maps: 0,
        dc: None,
        parent: Parent::default(),
        overlay: Overlay::default(),
    };
    let hr = sub.upload(layout, sub.full(), src);
    if hr < 0 {
        return Err(hr);
    }
    Ok(sub)
}
pub(super) fn initial(sub: &Sub) -> Initial {
    Initial {
        data: sub.addr(),
        row: sub.row,
        slice: sub.slice,
    }
}
pub(super) fn capture(res: usize, idx: u32, region: Region) -> Result<Sub, i32> {
    access::<Resource, _>(res, |r| {
        let sub = r.subs.get(idx as usize).ok_or(INVALID)?;
        if !sub.contains(region, r.layout) || sub.busy() || !sub.available(false) {
            return Err(INVALID);
        }
        if r.layout.planar {
            if r.layout.yv12 && sub.row % 2 != 0 {
                return Err(INVALID);
            }
            let [x, y, right, bottom, _, _] = region;
            let (w, h) = (right - x, bottom - y);
            let (row, slice) = r.layout.pitches(w, h, 1).ok_or(INVALID)?;
            let snap = Sub {
                dims: [w, h, 1],
                row,
                slice,
                size: slice,
                storage: Storage::new(slice)?,
                offset: 0,
                maps: 0,
                dc: None,
                parent: Parent::default(),
                overlay: Overlay::default(),
            };
            let src_h = sub.dims[1];
            let src_base = sub.addr();
            let dst_base = snap.addr();
            unsafe {
                for j in 0..h {
                    std::ptr::copy_nonoverlapping(
                        (src_base + ((y + j) * sub.row + x) as usize) as *const u8,
                        (dst_base + (j * row) as usize) as *mut u8,
                        w as usize,
                    );
                }
                if r.layout.yv12 {
                    let src_c_stride = (sub.row / 2) as usize;
                    let dst_c_stride = (row / 2) as usize;
                    let src_v = src_base + (src_h * sub.row) as usize;
                    let src_u = src_v + (src_h / 2) as usize * src_c_stride;
                    let dst_v = dst_base + (h * row) as usize;
                    let dst_u = dst_v + (h / 2) as usize * dst_c_stride;
                    let cx = (x / 2) as usize;
                    let cw = (w / 2) as usize;
                    for j in 0..(h / 2) as usize {
                        let sy = (y / 2) as usize + j;
                        std::ptr::copy_nonoverlapping(
                            (src_v + sy * src_c_stride + cx) as *const u8,
                            (dst_v + j * dst_c_stride) as *mut u8,
                            cw,
                        );
                        std::ptr::copy_nonoverlapping(
                            (src_u + sy * src_c_stride + cx) as *const u8,
                            (dst_u + j * dst_c_stride) as *mut u8,
                            cw,
                        );
                    }
                } else {
                    let src_uv = src_base + (src_h * sub.row) as usize;
                    let dst_uv = dst_base + (h * row) as usize;
                    for j in 0..h / 2 {
                        std::ptr::copy_nonoverlapping(
                            (src_uv + ((y / 2 + j) * sub.row + x) as usize) as *const u8,
                            (dst_uv + (j * row) as usize) as *mut u8,
                            w as usize,
                        );
                    }
                }
            }
            return Ok(snap);
        }
        let src = Initial {
            data: sub.pixel(region, r.layout),
            row: sub.row,
            slice: sub.slice,
        };
        unsafe { snapshot(r.layout, region, src) }
    })
    .unwrap_or(Err(INVALID))
}
pub(super) fn upload_owned(res: usize, idx: u32, area: Region, data: &Sub) -> i32 {
    access::<Resource, _>(res, |r| {
        let Some(sub) = r.subs.get(idx as usize) else {
            return INVALID;
        };
        let hr = unsafe { sub.upload(r.layout, area, initial(data)) };
        if hr == S_OK {
            r.mark(idx, area);
        }
        hr
    })
    .unwrap_or(INVALID)
}

pub unsafe extern "win64" fn wined3d_device_context_update_sub_resource(
    ctx: usize,
    res: usize,
    index: u32,
    region: usize,
    data: usize,
    row: u32,
    slice: u32,
    _flags: u32,
) {
    let Some((device, _)) = context(ctx) else {
        return;
    };
    let Some(dest) = Owned::acquire::<Resource>(res) else {
        return;
    };
    let Some(Some((layout, area))) = access::<Resource, _>(res, |r| {
        if r.device != device || r.desc.access & 1 == 0 {
            return None;
        }
        let s = r.subs.get(index as usize)?;
        let area = if region == 0 {
            s.full()
        } else {
            read::<Region>(region)?
        };
        (s.contains(area, r.layout) && !s.busy()).then_some((r.layout, area))
    }) else {
        return;
    };
    let Ok(payload) = snapshot(layout, area, Initial { data, row, slice }) else {
        return;
    };
    submit(ctx, move || upload_owned(dest.key(), index, area, &payload));
}

#[derive(Clone, Copy)]
struct CopyRegion {
    from: u32,
    source: Region,
    to: u32,
    dest: Region,
}
impl CopyRegion {
    fn full(idx: u32, sub: &Sub) -> Self {
        Self {
            from: idx,
            source: sub.full(),
            to: idx,
            dest: sub.full(),
        }
    }
    fn copy(self, source: usize, dest: usize) -> i32 {
        let data = match capture(source, self.from, self.source) {
            Ok(v) => v,
            Err(e) => return e,
        };
        upload_owned(dest, self.to, self.dest, &data)
    }
}
fn copy_batch(ctx: usize, source: usize, dest: usize, items: Vec<CopyRegion>) -> i32 {
    let (Some(src), Some(dst)) = (
        Owned::acquire::<Resource>(source),
        Owned::acquire::<Resource>(dest),
    ) else {
        return INVALID;
    };
    submit(ctx, move || {
        for item in &items {
            let hr = item.copy(src.key(), dst.key());
            if hr < 0 {
                return hr;
            }
        }
        S_OK
    })
}

pub unsafe extern "win64" fn wined3d_device_context_copy_sub_resource_region(
    ctx: usize,
    dst: usize,
    dst_index: u32,
    x: u32,
    y: u32,
    z: u32,
    src: usize,
    src_index: u32,
    region: usize,
    _flags: u32,
) -> i32 {
    let Some((device, _)) = context(ctx) else {
        return INVALID;
    };
    if src == dst && src_index == dst_index {
        return INVALID;
    }
    let (Some(s), Some(d)) = (surface(src, src_index), surface(dst, dst_index)) else {
        return INVALID;
    };
    if s.device != device
        || d.device != device
        || family(s.desc.format) != family(d.desc.format)
        || s.layout != d.layout
        || (s.desc.kind == 1) != (d.desc.kind == 1)
        || s.busy
        || d.busy
    {
        return INVALID;
    }
    let (y, z) = if s.desc.kind == 1 { (0, 0) } else { (y, z) };
    let [dw, dh, dd] = d.dims;
    if x >= dw || y >= dh || z >= dd {
        return INVALID;
    }
    let source = if region == 0 {
        [
            0,
            0,
            s.dims[0].min(dw - x),
            s.dims[1].min(dh - y),
            0,
            s.dims[2].min(dd - z),
        ]
    } else {
        let Some(a) = read::<Region>(region) else {
            return INVALID;
        };
        a
    };
    if access::<Resource, _>(src, |r| {
        r.subs
            .get(src_index as usize)
            .is_some_and(|v| v.contains(source, r.layout))
    }) != Some(true)
    {
        return INVALID;
    }
    let [left, top, right, bottom, front, back] = source;
    let (w, h, depth) = (right - left, bottom - top, back - front);
    if w > dw - x || h > dh - y || depth > dd - z {
        return INVALID;
    }
    let dest = [x, y, x + w, y + h, z, z + depth];
    if access::<Resource, _>(dst, |r| {
        r.subs
            .get(dst_index as usize)
            .is_some_and(|v| v.contains(dest, r.layout))
    }) != Some(true)
    {
        return INVALID;
    }
    copy_batch(
        ctx,
        src,
        dst,
        vec![CopyRegion {
            from: src_index,
            source,
            to: dst_index,
            dest,
        }],
    )
}

pub unsafe extern "win64" fn wined3d_device_context_copy_resource(
    ctx: usize,
    dst: usize,
    src: usize,
) {
    let Some((device, _)) = context(ctx) else {
        return;
    };
    if src == dst {
        return;
    }
    let Some(Some((desc, levels, layers, items))) = access::<Resource, _>(src, |r| {
        if r.device != device || r.subs.iter().any(Sub::busy) {
            return None;
        }
        let items = r
            .subs
            .iter()
            .enumerate()
            .map(|(i, s)| CopyRegion::full(i as u32, s))
            .collect::<Vec<_>>();
        Some((r.desc, r.levels, r.layers, items))
    }) else {
        return;
    };
    let Some(true) = access::<Resource, _>(dst, |r| {
        r.device == device
            && r.desc.kind == desc.kind
            && family(r.desc.format) == family(desc.format)
            && r.desc.width == desc.width
            && r.desc.height == desc.height
            && r.desc.depth == desc.depth
            && levels == r.levels
            && layers == r.layers
            && !r.subs.iter().any(Sub::busy)
    }) else {
        return;
    };
    copy_batch(ctx, src, dst, items);
}

pub unsafe extern "win64" fn wined3d_device_context_copy_uav_counter(
    ctx: usize,
    dst: usize,
    offset: u32,
    view: usize,
) {
    let Some((device, _)) = context(ctx) else {
        return;
    };
    if offset % 4 != 0 || !resource_for(device, dst, Some(false)) {
        return;
    }
    let Some(true) = access::<Uav, _>(view, |v| v.info.device == device && v.counter.is_some())
    else {
        return;
    };
    let (Some(dst), Some(view)) = (Owned::acquire::<Resource>(dst), Owned::acquire::<Uav>(view))
    else {
        return;
    };
    submit(ctx, move || {
        let Some(Some(count)) = access::<Uav, _>(view.key(), |v| v.counter) else {
            return INVALID;
        };
        access::<Resource, _>(dst.key(), |r| {
            let s = &r.subs[0];
            if offset > s.size || s.size - offset < 4 || !s.available(true) || s.busy() {
                return INVALID;
            }
            ((s.addr() + offset as usize) as *mut u32).write_unaligned(count);
            S_OK
        })
        .unwrap_or(INVALID)
    });
}

pub unsafe extern "win64" fn wined3d_device_context_discard_resource(
    ctx: usize,
    res: usize,
    desc: usize,
) {
    let Some((device, _)) = context(ctx) else {
        return;
    };
    if !resource_for(device, res, None) {
        return;
    }
    let range = if desc == 0 {
        None
    } else {
        let Some(v) = read::<[u32; 6]>(desc) else {
            return;
        };
        Some(v)
    };
    let Some(dest) = Owned::acquire::<Resource>(res) else {
        return;
    };
    submit(ctx, move || {
        access::<Resource, _>(dest.key(), |r| {
            let (level, levels, layer, layers) = match range {
                None => (0, r.levels, 0, r.layers),
                Some([format, _, first, count, _, _]) if !r.texture() => {
                    let stride = if format == 0 {
                        r.stride.max(1)
                    } else {
                        layout(format).map_or(0, |v| v.bytes)
                    };
                    // Wine retains the original allocation on partial buffer discard.
                    if first != 0 || count.checked_mul(stride) != Some(r.desc.size) {
                        return S_OK;
                    }
                    (0, 1, 0, 1)
                }
                Some([_, _, a, b, c, d]) => (a, b, c, d),
            };
            if level >= r.levels
                || levels > r.levels - level
                || layer >= r.layers
                || layers > r.layers - layer
            {
                return INVALID;
            }
            let mut replacements = Vec::new();
            for i in layer..layer + layers {
                for j in level..level + levels {
                    let idx = (i * r.levels + j) as usize;
                    let s = &r.subs[idx];
                    if s.busy() {
                        return INVALID;
                    }
                    // A caller-supplied allocation cannot be invalidated by the device.
                    if s.storage.owned() {
                        let data = match Storage::new(s.size) {
                            Ok(v) => v,
                            Err(e) => return e,
                        };
                        replacements.push((idx, data));
                    }
                }
            }
            for (idx, data) in replacements {
                let s = &mut r.subs[idx];
                s.dc = None;
                s.storage = data;
                s.offset = 0;
            }
            S_OK
        })
        .unwrap_or(INVALID)
    });
}

pub unsafe extern "win64" fn wined3d_device_evict_managed_resources(device: usize) {
    if !is::<Device>(device) {
        return;
    }
    for key in instances::<Resource>() {
        access::<Resource, _>(key, |r| {
            if r.device != device || r.desc.usage & MANAGED == 0 || r.subs.iter().any(Sub::busy) {
                return;
            }
            // The CPU image remains authoritative. Evict cached GDI objects
            // and invalidate every level-zero dirty-region list.
            for s in &mut r.subs {
                s.dc = None;
            }
            for i in 0..r.layers {
                let idx = i * r.levels;
                r.mark(idx, r.subs[idx as usize].full());
            }
        });
    }
}

fn mip_area(area: Region, level: u32, s: &Sub, layout: Layout) -> Option<Region> {
    let [x, y, r, b, z, k] = area;
    let scale = 1 << level;
    let (w, h) = if layout.planar {
        (2, 2)
    } else {
        (layout.bw, layout.bh)
    };
    let result = [
        x / scale / w * w,
        y / scale / h * h,
        (r.div_ceil(scale).div_ceil(w) * w).min(s.dims[0]),
        (b.div_ceil(scale).div_ceil(h) * h).min(s.dims[1]),
        z / scale,
        k.div_ceil(scale).min(s.dims[2]),
    ];
    s.contains(result, layout).then_some(result)
}

pub unsafe extern "win64" fn wined3d_device_update_texture(
    device: usize,
    src: usize,
    dst: usize,
) -> i32 {
    if !is::<Device>(device) || src == dst {
        return INVALID;
    }
    let Some(Some((desc, levels, layers))) = access::<Resource, _>(dst, |r| {
        (r.texture()
            && r.device == device
            && r.desc.access & 2 == 0
            && !r.subs.iter().any(Sub::busy))
        .then_some((r.desc, r.levels, r.layers))
    }) else {
        return INVALID;
    };
    let Some(Some((items, dirty))) = access::<Resource, _>(src, |r| {
        if r.device != device
            || r.desc.kind != desc.kind
            || r.layers != layers
            || r.desc.format != desc.format
            || r.desc.access & 1 != 0
            || r.desc.usage & 0x0040_0000 != 0
            || r.subs.iter().any(Sub::busy)
        {
            return None;
        }
        let wanted = [desc.width, desc.height, desc.depth];
        let skip = r.subs[..r.levels as usize]
            .iter()
            .position(|v| v.dims == wanted)? as u32;
        let mut items = vec![];
        for i in 0..layers {
            for j in 0..levels.min(r.levels - skip) {
                let from = i * r.levels + j + skip;
                let to = i * levels + j;
                let s = &r.subs[from as usize];
                if let Some(regions) = r.dirty.get(i as usize) {
                    for &area in regions {
                        if let Some(source) = mip_area(area, j + skip, s, r.layout) {
                            items.push(CopyRegion {
                                from,
                                source,
                                to,
                                dest: source,
                            });
                        }
                    }
                } else {
                    items.push(CopyRegion {
                        from,
                        source: s.full(),
                        to,
                        dest: s.full(),
                    });
                }
            }
        }
        let dirty = r.dirty.iter_mut().map(std::mem::take).collect::<Vec<_>>();
        Some((items, dirty))
    }) else {
        return INVALID;
    };
    let hr = copy_batch(
        wined3d_device_get_immediate_context(device),
        src,
        dst,
        items,
    );
    if hr < 0 {
        access::<Resource, _>(src, |r| {
            for (layer, regions) in dirty.into_iter().enumerate() {
                for region in regions {
                    r.mark(layer as u32 * r.levels, region);
                }
            }
        });
    }
    hr
}
