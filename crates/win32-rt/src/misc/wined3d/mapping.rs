//! Wine 12 dlls/wined3d/{buffer,texture,resource,cs,device}.c
//! (LGPL-2.1-or-later). Direct maps of CPU storage, deferred write uploads,
//! streaming buffers and GDI views.
use super::*;
use crate::misc::gdi32;
use std::sync::Arc;

const DISCARD: u32 = 0x2000;
const NO_OVERWRITE: u32 = 0x1000;
const NO_DIRTY: u32 = 0x8000;

pub(super) struct DeferredMap {
    dest: Owned,
    area: Region,
    bytes: Arc<Storage>,
    info: Mapped,
}

unsafe fn map(res: usize, idx: u32, dst: usize, region: usize, flags: u32, deferred: usize) -> i32 {
    if flags & (MAP_READ | MAP_WRITE) == 0 || !output::<Mapped>(dst) {
        return E_INVALIDARG;
    }
    let mut staged = None;
    let Some(result) = access::<Resource, _>(res, |r| {
        if (flags & MAP_READ != 0 && r.desc.access & 4 == 0)
            || (flags & MAP_WRITE != 0 && r.desc.access & 8 == 0)
        {
            return Err(E_INVALIDARG);
        }
        if r.flags & 4 == 0
            && r.subs
                .iter()
                .any(|s| s.dc.as_ref().is_some_and(|dc| dc.refs != 0))
        {
            return Err(INVALID);
        }
        let texture = r.texture();
        let sub = r.subs.get_mut(idx as usize).ok_or(E_INVALIDARG)?;
        if (texture && sub.busy()) || sub.maps == u32::MAX {
            return Err(INVALID);
        }
        let area = if region == 0 {
            sub.full()
        } else {
            read::<Region>(region).ok_or(INVALID)?
        };
        if !sub.contains(area, r.layout) || !sub.available(flags & MAP_WRITE != 0) {
            return Err(INVALID);
        }
        if r.layout.planar && area != sub.full() {
            return Err(NOT_AVAILABLE);
        }
        let mut mapped = Mapped {
            row: sub.row,
            slice: sub.slice,
            data: sub.pixel(area, r.layout),
        };
        if deferred != 0 {
            if flags & MAP_READ != 0
                || flags & (DISCARD | NO_OVERWRITE) == 0
                || r.desc.usage & DYNAMIC == 0
            {
                return Err(E_INVALIDARG);
            }
            let dest = Owned::acquire::<Resource>(res).ok_or(INVALID)?;
            let bytes = Storage::new(sub.size)?;
            mapped.data = bytes.base;
            staged = Some(DeferredMap {
                dest,
                area,
                bytes,
                info: mapped,
            });
        } else {
            sub.maps += 1;
            if flags & (MAP_WRITE | NO_DIRTY) == MAP_WRITE {
                r.mark(idx, area);
            }
        }
        Ok(mapped)
    }) else {
        return INVALID;
    };
    let mapped = match result {
        Ok(m) => m,
        Err(e) => return e,
    };
    if let Some(upload) = staged {
        if access::<Context, _>(deferred, |c| {
            use std::collections::hash_map::Entry;
            if let Entry::Vacant(e) = c.maps.entry((res, idx)) {
                e.insert(upload);
                true
            } else {
                false
            }
        }) != Some(true)
        {
            return INVALID;
        }
    }
    write(dst, mapped);
    S_OK
}

pub unsafe extern "win64" fn wined3d_resource_map(
    res: usize,
    idx: u32,
    dst: usize,
    region: usize,
    flags: u32,
) -> i32 {
    map(res, idx, dst, region, flags, 0)
}
pub unsafe extern "win64" fn wined3d_resource_unmap(res: usize, idx: u32) -> i32 {
    access::<Resource, _>(res, |r| {
        let texture = r.texture();
        let Some(sub) = r.subs.get_mut(idx as usize) else {
            return E_INVALIDARG;
        };
        if sub.maps == 0 {
            return if texture && !sub.busy() {
                NOT_LOCKED
            } else {
                S_OK
            };
        }
        sub.maps -= 1;
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_device_context_map(
    ctx: usize,
    res: usize,
    idx: u32,
    dst: usize,
    region: usize,
    flags: u32,
) -> i32 {
    let Some((dev, deferred)) = context(ctx) else {
        return INVALID;
    };
    if !resource_for(dev, res, None) {
        return INVALID;
    }
    map(res, idx, dst, region, flags, if deferred { ctx } else { 0 })
}
pub unsafe extern "win64" fn wined3d_device_context_unmap(ctx: usize, res: usize, idx: u32) -> i32 {
    let Some((dev, deferred)) = context(ctx) else {
        return INVALID;
    };
    if !resource_for(dev, res, None) {
        return INVALID;
    }
    if !deferred {
        return wined3d_resource_unmap(res, idx);
    }
    access::<Context, _>(ctx, |c| {
        let Some(upload) = c.maps.remove(&(res, idx)) else {
            return NOT_LOCKED;
        };
        c.commands.push(Arc::new(move || {
            let upload = &upload;
            let data = Initial {
                data: upload.bytes.base,
                row: upload.info.row,
                slice: upload.info.slice,
            };
            access::<Resource, _>(upload.dest.key(), |r| {
                let Some(sub) = r.subs.get(idx as usize) else {
                    return INVALID;
                };
                let hr = sub.upload(r.layout, upload.area, data);
                if hr >= 0 {
                    r.mark(idx, upload.area);
                }
                hr
            })
            .unwrap_or(INVALID)
        }));
        S_OK
    })
    .unwrap_or(INVALID)
}

pub unsafe extern "win64" fn wined3d_resource_preload(res: usize) {
    // NO3D keeps the canonical copy in system memory. Fault in the pages
    // now, without modifying externally supplied memory or touching live maps.
    access::<Resource, _>(res, |r| {
        for sub in &r.subs {
            if sub.busy() || !sub.available(false) {
                continue;
            }
            for offset in (0..sub.size as usize).step_by(4096) {
                std::ptr::read_volatile((sub.addr() + offset) as *const u8);
            }
        }
    });
}

fn is_gdi_ddi_format(format: u32) -> bool {
    matches!(format, 1 | 2 | 3 | 6 | RGB565 | 117 | BGRA | BGRX)
}

unsafe fn sync_sub_to_shadow(sub: &Sub, format: u32, shadow: &Storage) -> Result<(), i32> {
    let src_codec = Codec::new(format).ok_or(INVALID)?;
    let dst_codec = Codec::new(BGRA).ok_or(INVALID)?;
    let [w, h, _] = sub.dims;
    for y in 0..h {
        for x in 0..w {
            let raw = load_texel(texel(sub, src_codec.size, x, y, 0), src_codec.size);
            let bgra = dst_codec.encode(src_codec.decode(raw));
            let dst_addr = shadow.base + ((y * w + x) as usize) * 4;
            store_texel(dst_addr, 4, bgra);
        }
    }
    Ok(())
}

unsafe fn sync_shadow_to_sub(shadow: &Storage, sub: &Sub, format: u32) -> Result<(), i32> {
    let src_codec = Codec::new(BGRA).ok_or(INVALID)?;
    let dst_codec = Codec::new(format).ok_or(INVALID)?;
    let [w, h, _] = sub.dims;
    for y in 0..h {
        for x in 0..w {
            let src_addr = shadow.base + ((y * w + x) as usize) * 4;
            let raw = load_texel(src_addr, 4);
            let encoded = dst_codec.encode(src_codec.decode(raw));
            store_texel(texel(sub, dst_codec.size, x, y, 0), dst_codec.size, encoded);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn wined3d_texture_get_dc(res: usize, idx: u32, dst: usize) -> i32 {
    if !output::<usize>(dst) {
        return INVALID;
    }
    access::<Resource, _>(res, |r| {
        if r.desc.kind != 3 || r.flags & 12 == 0 {
            return INVALID;
        }
        if r.flags & 4 == 0 && r.subs.iter().any(Sub::busy) {
            return INVALID;
        }
        let format = r.desc.format;
        if format == P8 {
            log::warn!("wined3d_texture_get_dc: palettized P8 GDI DC is unsupported on NO3D");
            return NOT_AVAILABLE;
        }
        if !is_gdi_ddi_format(format) {
            log::warn!("wined3d_texture_get_dc: format {format} does not support GDI DC");
            return INVALID;
        }
        let Some(sub) = r.subs.get_mut(idx as usize) else {
            return INVALID;
        };
        if !sub.available(true) || sub.maps != 0 {
            return INVALID;
        }
        if sub.dc.is_none() {
            if matches!(format, BGRA | BGRX) {
                let (dc, bitmap) = gdi32::create_external_surface_dc(
                    sub.dims[0] as usize,
                    sub.dims[1] as usize,
                    sub.row as usize,
                    sub.addr(),
                    sub.size as usize,
                    sub.storage.clone(),
                );
                sub.dc = Some(SurfaceDc {
                    dc,
                    bitmap,
                    refs: 0,
                    shadow: None,
                });
            } else {
                let Some(shadow_row) = sub.dims[0].checked_mul(4) else {
                    return E_OUTOFMEMORY;
                };
                let Some(shadow_size) = shadow_row.checked_mul(sub.dims[1]) else {
                    return E_OUTOFMEMORY;
                };
                let shadow = match Storage::new(shadow_size) {
                    Ok(s) => s,
                    Err(e) => return e,
                };
                if let Err(e) = sync_sub_to_shadow(sub, format, &shadow) {
                    return e;
                }
                let (dc, bitmap) = gdi32::create_external_surface_dc(
                    sub.dims[0] as usize,
                    sub.dims[1] as usize,
                    shadow_row as usize,
                    shadow.base,
                    shadow_size as usize,
                    shadow.clone(),
                );
                sub.dc = Some(SurfaceDc {
                    dc,
                    bitmap,
                    refs: 0,
                    shadow: Some(shadow),
                });
            }
        }
        let dc = sub.dc.as_mut().unwrap();
        if dc.refs == u32::MAX {
            return INVALID;
        }
        dc.refs += 1;
        write(dst, dc.dc);
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_texture_release_dc(
    res: usize,
    idx: u32,
    handle: usize,
) -> i32 {
    access::<Resource, _>(res, |r| {
        let format = r.desc.format;
        let swapchain_usage = r.desc.usage & 0x0200_0000 != 0;
        let Some(sub) = r.subs.get_mut(idx as usize) else {
            return INVALID;
        };
        let (drop_dc, shadow) = {
            let Some(dc) = sub.dc.as_mut() else {
                return INVALID;
            };
            if dc.dc != handle || dc.refs == 0 {
                return INVALID;
            }
            dc.refs -= 1;
            let shadow = dc.shadow.clone();
            let drop_dc = dc.refs == 0 && (shadow.is_some() || !swapchain_usage);
            (drop_dc, shadow)
        };
        if drop_dc {
            sub.dc = None;
        }
        if let Some(shadow) = shadow {
            if !sub.available(true) {
                return INVALID;
            }
            if let Err(e) = sync_shadow_to_sub(&shadow, sub, format) {
                return e;
            }
        }
        let area = sub.full();
        r.mark(idx, area);
        S_OK
    })
    .unwrap_or(INVALID)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Streaming {
    pub buffer: usize,
    pub pos: u32,
    pub bind: u32,
}
pub unsafe extern "win64" fn wined3d_streaming_buffer_map(
    dev: usize,
    stream: usize,
    size: u32,
    stride: u32,
    position: usize,
    address: usize,
) -> i32 {
    if size == 0
        || stride == 0
        || !output::<u32>(position)
        || !output::<usize>(address)
        || !output::<Streaming>(stream)
    {
        return INVALID;
    }
    let Some(mut s) = read::<Streaming>(stream) else {
        return INVALID;
    };
    let old = s.buffer;
    let mut capacity = if old == 0 {
        0
    } else {
        if !resource_for(dev, old, Some(false)) {
            return INVALID;
        }
        let Some(n) = access::<Resource, _>(old, |r| r.desc.size) else {
            return INVALID;
        };
        n
    };
    if capacity < size {
        capacity = size.max(capacity.saturating_mul(2)).max(512 * 1024);
        let desc = [capacity, DYNAMIC, s.bind, 9, 0, 0];
        let hr = wined3d_buffer_create(
            dev,
            desc.as_ptr() as usize,
            0,
            0,
            0,
            &mut s.buffer as *mut usize as usize,
        );
        if hr < 0 {
            return hr;
        }
        s.pos = 0;
    }
    let (start, flags) = match s.pos.div_ceil(stride).checked_mul(stride) {
        Some(p) if p <= capacity - size => (p, NO_OVERWRITE),
        _ => (0, DISCARD),
    };
    let area = [start, 0, start + size, 1, 0, 1];
    let mut info = Mapped::default();
    let hr = wined3d_resource_map(
        s.buffer,
        0,
        &mut info as *mut Mapped as usize,
        area.as_ptr() as usize,
        MAP_WRITE | flags,
    );
    if hr < 0 {
        if old != s.buffer {
            wined3d_buffer_decref(s.buffer);
        }
        return hr;
    }
    s.pos = start + size;
    write(stream, s);
    write(position, start);
    write(address, info.data);
    if old != 0 && old != s.buffer {
        wined3d_buffer_decref(old);
    }
    S_OK
}
pub unsafe extern "win64" fn wined3d_streaming_buffer_unmap(stream: usize) {
    if let Some(s) = read::<Streaming>(stream) {
        if resource_kind(s.buffer, false) {
            wined3d_resource_unmap(s.buffer, 0);
        }
    }
}
pub unsafe extern "win64" fn wined3d_streaming_buffer_upload(
    dev: usize,
    stream: usize,
    src: usize,
    size: u32,
    stride: u32,
    pos: usize,
) -> i32 {
    if !valid(src, size as usize, false) {
        return INVALID;
    }
    // The source may point into the old buffer, which a growing map releases.
    let _pin = read::<Streaming>(stream).and_then(|s| Owned::acquire::<Resource>(s.buffer));
    let mut dst = 0usize;
    let hr = wined3d_streaming_buffer_map(
        dev,
        stream,
        size,
        stride,
        pos,
        &mut dst as *mut usize as usize,
    );
    if hr < 0 {
        return hr;
    }
    std::ptr::copy(src as *const u8, dst as *mut u8, size as usize);
    wined3d_streaming_buffer_unmap(stream);
    S_OK
}

const NOT_OVERLAY: i32 = 0x88760244u32 as i32;
const INVISIBLE: i32 = 0x88760241u32 as i32;
const OVERLAY: u32 = 0x0800_0000;
const OVERLAY_HIDE: u32 = 0x200;
const OVERLAY_SHOW: u32 = 0x4000;
const OVERLAY_KNOWN_FLAGS: u32 = 0x00fb_ffff;
pub unsafe extern "win64" fn wined3d_texture_update_overlay(
    res: usize,
    idx: u32,
    src: usize,
    target: usize,
    target_idx: u32,
    dst: usize,
    flags: u32,
) -> i32 {
    let Some((dev, Some(src_bounds))) = access::<Resource, _>(res, |r| {
        (
            r.device,
            (r.desc.usage & OVERLAY != 0 && r.desc.kind == 3)
                .then(|| r.subs.get(idx as usize).map(Sub::rect))
                .flatten(),
        )
    }) else {
        return NOT_OVERLAY;
    };
    let Some(Some(dst_bounds)) = access::<Resource, _>(target, |r| {
        if r.desc.kind != 3 || r.device != dev {
            return None;
        }
        r.subs.get(target_idx as usize).map(Sub::rect)
    }) else {
        return INVALID;
    };
    if flags & !OVERLAY_KNOWN_FLAGS != 0
        || flags & (OVERLAY_HIDE | OVERLAY_SHOW) == (OVERLAY_HIDE | OVERLAY_SHOW)
    {
        return INVALID;
    }
    let Some(origin) = (if src == 0 {
        Some(src_bounds)
    } else {
        read::<Rect>(src)
    }) else {
        return INVALID;
    };
    let Some(dest) = (if dst == 0 {
        Some(dst_bounds)
    } else {
        read::<Rect>(dst)
    }) else {
        return INVALID;
    };
    if flags & OVERLAY_HIDE == 0
        && (origin[0] < 0
            || origin[1] < 0
            || origin[2] <= origin[0]
            || origin[3] <= origin[1]
            || origin[2] > src_bounds[2]
            || origin[3] > src_bounds[3]
            || dest[2] <= dest[0]
            || dest[3] <= dest[1])
    {
        return INVALID_RECT;
    }
    if flags & !(OVERLAY_HIDE | OVERLAY_SHOW) != 0 {
        log::warn!(
            "wined3d_texture_update_overlay: rejecting unsupported hardware overlay effect flags {flags:#x} on NO3D"
        );
        return NOT_AVAILABLE;
    }
    access::<Resource, _>(res, |r| {
        let overlay = &mut r.subs[idx as usize].overlay;
        if flags & OVERLAY_SHOW != 0 {
            overlay.target = target;
            overlay.target_idx = target_idx;
        } else if flags & OVERLAY_HIDE != 0
            || overlay.target != target
            || overlay.target_idx != target_idx
        {
            overlay.target = 0;
        }
        if flags & OVERLAY_HIDE != 0 {
            *overlay = Overlay::default();
        } else {
            overlay.source = origin;
            overlay.dest = dest;
        }
        S_OK
    })
    .unwrap_or(NOT_OVERLAY)
}
pub unsafe extern "win64" fn wined3d_texture_get_overlay_position(
    res: usize,
    idx: u32,
    x: usize,
    y: usize,
) -> i32 {
    if !output::<i32>(x) || !output::<i32>(y) {
        return INVALID;
    }
    access::<Resource, _>(res, |r| {
        if r.desc.usage & OVERLAY == 0 {
            return NOT_OVERLAY;
        }
        let Some(s) = r.subs.get(idx as usize) else {
            return NOT_OVERLAY;
        };
        if !is::<Resource>(s.overlay.target) {
            write(x, 0i32);
            write(y, 0i32);
            return INVISIBLE;
        }
        write(x, s.overlay.dest[0]);
        write(y, s.overlay.dest[1]);
        S_OK
    })
    .unwrap_or(NOT_OVERLAY)
}
pub unsafe extern "win64" fn wined3d_texture_set_overlay_position(
    res: usize,
    idx: u32,
    x: i32,
    y: i32,
) -> i32 {
    access::<Resource, _>(res, |r| {
        if r.desc.usage & OVERLAY == 0 {
            return NOT_OVERLAY;
        }
        let Some(s) = r.subs.get_mut(idx as usize) else {
            return NOT_OVERLAY;
        };
        let [a, b, c, d] = s.overlay.dest;
        s.overlay.dest = [
            x,
            y,
            x.wrapping_add(c.wrapping_sub(a)),
            y.wrapping_add(d.wrapping_sub(b)),
        ];
        S_OK
    })
    .unwrap_or(NOT_OVERLAY)
}
