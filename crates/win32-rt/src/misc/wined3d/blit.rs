//! CPU blits and mip generation. Uses Wine 12 dlls/wined3d/
//! {texture,device,cs}.c rectangles, flags and format IDs.
use super::*;

#[derive(Clone, Copy, Default)]
struct Effects {
    mirror: u32,
    src_key: Option<[u32; 2]>,
    dst_key: Option<[u32; 2]>,
    alpha: bool,
    raw: bool,
    linear: bool,
}

impl Effects {
    fn simple(self) -> bool {
        self.mirror == 0 && self.src_key.is_none() && self.dst_key.is_none() && !self.alpha
    }
    unsafe fn parse(
        flags: u32,
        fx: usize,
        filter: u32,
        src: usize,
        dst: usize,
    ) -> Result<Self, i32> {
        if filter > 2 {
            return Err(INVALID);
        }
        if flags & !0xe901e800 != 0 {
            log::warn!(
                "wined3d_device_context_blt: rejecting unsupported blit flags {flags:#x}"
            );
            return Err(NOT_AVAILABLE);
        }
        let words = if flags & 0x14800 != 0 {
            read::<[u32; 6]>(fx).ok_or(INVALID)?
        } else {
            [0; 6]
        };
        let mirror = if flags & 0x800 != 0 { words[0] } else { 0 };
        if (mirror & 0x70).count_ones() > 1 {
            return Err(INVALID);
        }
        if mirror & !0x7f != 0 {
            log::warn!(
                "wined3d_device_context_blt: rejecting unsupported blit fx {mirror:#x} (flags {flags:#x})"
            );
            return Err(NOT_AVAILABLE);
        }
        let src_key = if flags & 0x10000 != 0 {
            Some([words[3], words[4]])
        } else if flags & 0x8000 != 0 {
            Some(
                access::<Resource, _>(src, |r| r.keys[2])
                    .flatten()
                    .ok_or(INVALID)?,
            )
        } else {
            None
        };
        let dst_key = if flags & 0x4000 != 0 {
            Some([words[1], words[2]])
        } else if flags & 0x2000 != 0 {
            Some(
                access::<Resource, _>(dst, |r| r.keys[0])
                    .flatten()
                    .ok_or(INVALID)?,
            )
        } else {
            None
        };
        Ok(Self {
            mirror,
            src_key,
            dst_key,
            alpha: flags & 0x80000000 != 0,
            raw: flags & 0x20000000 != 0,
            linear: filter == 2,
        })
    }
    fn transform(self, uvw: [f32; 3]) -> [f32; 3] {
        let [mut u, mut v, w] = uvw;
        if self.mirror & 2 != 0 {
            u = 1. - u;
        }
        if self.mirror & 4 != 0 {
            v = 1. - v;
        }
        match self.mirror & 0x70 {
            0x10 => [1. - u, 1. - v, w],
            0x20 => [1. - v, u, w],
            0x40 => [v, 1. - u, w],
            _ => [u, v, w],
        }
    }
}

unsafe fn sample_linear(src: &Sub, codec: Codec, uvw: [f32; 3]) -> Color {
    let mut a = [0u32; 3];
    let mut b = [0u32; 3];
    let mut t = [0f32; 3];
    for i in 0..3 {
        let v = (uvw[i] * src.dims[i] as f32 - 0.5).clamp(0., (src.dims[i] - 1) as f32);
        a[i] = v as u32;
        b[i] = (a[i] + 1).min(src.dims[i] - 1);
        t[i] = v - a[i] as f32;
    }
    let pixel = |x, y, z| codec.decode(load_texel(texel(src, codec.size, x, y, z), codec.size));
    let plane = |z| {
        mix(
            mix(pixel(a[0], a[1], z), pixel(b[0], a[1], z), t[0]),
            mix(pixel(a[0], b[1], z), pixel(b[0], b[1], z), t[0]),
            t[1],
        )
    };
    if t[2] == 0. {
        plane(a[2])
    } else {
        mix(plane(a[2]), plane(b[2]), t[2])
    }
}

#[derive(Clone, Copy)]
struct Blit {
    source: Region,
    dest: Region,
    from: u32,
    to: u32,
    src_format: u32,
    dst_format: u32,
    effects: Effects,
}

fn extent([x, y, r, b, z, k]: Region) -> [u32; 3] {
    [r - x, b - y, k - z]
}
fn keyed(raw: u128, codec: Codec, key: [u32; 2]) -> bool {
    let value = (raw & codec.rgb_mask()) as u32;
    (key[0]..=key[1]).contains(&value)
}
impl Blit {
    fn direct(self) -> bool {
        self.effects.simple()
            && extent(self.source) == extent(self.dest)
            && (self.src_format == self.dst_format || self.effects.raw)
    }
    fn supported(self) -> bool {
        let (Some(s), Some(d)) = (layout(self.src_format), layout(self.dst_format)) else {
            return false;
        };
        if self.direct() {
            return s == d;
        }
        if self.effects.raw || s.planar || d.planar || s.bw != 1 || d.bw != 1 {
            return false;
        }
        let (Some(a), Some(b)) = (Codec::new(self.src_format), Codec::new(self.dst_format)) else {
            return false;
        };
        if self.effects.linear && (self.effects.src_key.is_some() || self.effects.alpha) {
            return false;
        }
        if !a.normalized() || !b.normalized() {
            return self.src_format == self.dst_format
                && !self.effects.linear
                && !self.effects.alpha;
        }
        true
    }
    fn run(self, src: usize, dst: usize) -> i32 {
        let packed = match capture(src, self.from, self.source) {
            Ok(data) => data,
            Err(e) => return e,
        };
        if self.direct() {
            return upload_owned(dst, self.to, self.dest, &packed);
        }
        let (Some(a), Some(b)) = (Codec::new(self.src_format), Codec::new(self.dst_format)) else {
            return NOT_AVAILABLE;
        };
        access::<Resource, _>(dst, |r| {
            let Some(out) = r.subs.get(self.to as usize) else {
                return INVALID;
            };
            if out.busy() {
                return SURFACE_BUSY;
            }
            if !out.contains(self.dest, r.layout)
                || !out.available(true)
                || b.size != r.layout.bytes as usize
            {
                return INVALID;
            }
            unsafe {
                self.convert(&packed, out, a, b);
            }
            r.mark(self.to, self.dest);
            S_OK
        })
        .unwrap_or(INVALID)
    }
    unsafe fn convert(self, src: &Sub, dst: &Sub, a: Codec, b: Codec) {
        let [w, h, d] = extent(self.dest);
        let fx = self.effects;
        let [left, top, _, _, front, _] = self.dest;
        let norm = |p: u32, n: u32| (p as f32 + 0.5) / n as f32;
        for z in 0..d {
            for y in 0..h {
                for x in 0..w {
                    let uvw = fx.transform([norm(x, w), norm(y, h), norm(z, d)]);
                    let dest = texel(dst, b.size, left + x, top + y, front + z);
                    if let Some(key) = fx.dst_key {
                        if !keyed(load_texel(dest, b.size), b, key) {
                            continue;
                        }
                    }
                    let value = if fx.linear {
                        b.encode(sample_linear(src, a, uvw))
                    } else {
                        let [px, py, pz] = std::array::from_fn(|i| {
                            ((uvw[i] * src.dims[i] as f32) as u32).min(src.dims[i] - 1)
                        });
                        let raw = load_texel(texel(src, a.size, px, py, pz), a.size);
                        if fx.src_key.is_some_and(|key| keyed(raw, a, key))
                            || (fx.alpha && a.decode(raw)[3] == 0.)
                        {
                            continue;
                        }
                        if self.src_format == self.dst_format {
                            raw
                        } else {
                            b.encode(a.decode(raw))
                        }
                    };
                    store_texel(dest, b.size, value);
                }
            }
        }
    }
}

pub unsafe extern "win64" fn wined3d_device_context_blt(
    ctx: usize,
    dst: usize,
    to: u32,
    dst_rect: usize,
    src: usize,
    from: u32,
    src_rect: usize,
    flags: u32,
    fx: usize,
    filter: u32,
) -> i32 {
    let Some((device, _)) = context(ctx) else {
        return INVALID;
    };
    let (Some(s), Some(d)) = (surface(src, from), surface(dst, to)) else {
        return INVALID;
    };
    if s.desc.kind != 3 || d.desc.kind != 3 || filter > 2 {
        return INVALID;
    }
    let (Some(dr), Some(sr)) = (read::<Rect>(dst_rect), read::<Rect>(src_rect)) else {
        return INVALID;
    };
    let dest = match d.area(dr) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let source = match s.area(sr) {
        Ok(a) => a,
        Err(e) => return e,
    };
    if s.busy || d.busy {
        return SURFACE_BUSY;
    }
    let s_ds = depth_layout(s.desc.format).ok();
    let d_ds = depth_layout(d.desc.format).ok();
    if s_ds.is_some() != d_ds.is_some()
        || s_ds.is_some_and(|(_, st, _, _)| st != 0) != d_ds.is_some_and(|(_, st, _, _)| st != 0)
    {
        return INVALID;
    }
    if s.device != d.device || d.device != device {
        return E_NOTIMPL;
    }
    let effects = match Effects::parse(flags, fx, filter, src, dst) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let blit = Blit {
        source,
        dest,
        from,
        to,
        src_format: s.desc.format,
        dst_format: d.desc.format,
        effects,
    };
    if !blit.supported() {
        log::warn!(
            "wined3d_device_context_blt: rejecting unsupported blit format {} -> {} (flags={flags:#x}, filter={filter})",
            s.desc.format,
            d.desc.format
        );
        return NOT_AVAILABLE;
    }
    let (Some(src), Some(dst)) = (
        Owned::acquire::<Resource>(src),
        Owned::acquire::<Resource>(dst),
    ) else {
        return INVALID;
    };
    submit(ctx, move || blit.run(src.key(), dst.key()))
}

pub unsafe extern "win64" fn wined3d_device_context_resolve_sub_resource(
    ctx: usize,
    dst: usize,
    to: u32,
    src: usize,
    from: u32,
    flags: u32,
    format: u32,
) {
    let Some((device, _)) = context(ctx) else {
        return;
    };
    let (Some(s), Some(d)) = (surface(src, from), surface(dst, to)) else {
        return;
    };
    if s.device != device || d.device != device || s.desc.kind != 3 || d.desc.kind != 3 {
        return;
    }
    if s.desc.samples != 0 || d.desc.samples != 0 {
        log::warn!(
            "wined3d_device_context_resolve_sub_resource: multisampled textures (src={}, dst={}) are unsupported on NO3D",
            s.desc.samples,
            d.desc.samples
        );
        return;
    }
    if format != 0
        && (family(format) != family(s.desc.format) || family(format) != family(d.desc.format))
    {
        log::warn!(
            "wined3d_device_context_resolve_sub_resource: incompatible resolve format {} for src {} -> dst {}",
            format,
            s.desc.format,
            d.desc.format
        );
        return;
    }
    let dr = d.rect();
    let sr = s.rect();
    let fx = [0, 0, 0, 0, 0, format];
    let blt_flags = if format != 0
        && (typeless(s.desc.format) || typeless(d.desc.format))
        && s.dims == d.dims
        && s.layout == d.layout
    {
        flags | 0x2000_0000
    } else {
        flags
    };
    let hr = wined3d_device_context_blt(
        ctx,
        dst,
        to,
        dr.as_ptr() as usize,
        src,
        from,
        sr.as_ptr() as usize,
        blt_flags,
        fx.as_ptr() as usize,
        1,
    );
    if hr < 0 {
        log::warn!("wined3d_device_context_resolve_sub_resource: resolve blit failed ({hr:#x})");
    }
}

pub unsafe extern "win64" fn wined3d_device_context_generate_mipmaps(ctx: usize, view: usize) {
    let Some((device, _)) = context(ctx) else {
        return;
    };
    let Some(owner) = hold_srv(view) else { return };
    let Some(info) = access::<Srv, _>(view, |s| s.info) else {
        return;
    };
    if info.device != device {
        return;
    }
    if !Codec::new(info.format).is_some_and(Codec::normalized) {
        log::warn!(
            "wined3d_device_context_generate_mipmaps: ignoring non-filterable format {}",
            info.format
        );
        return;
    }
    let Some(Some(batch)) = access::<Resource, _>(info.resource, |r| {
        if !r.texture() || r.desc.usage & 8 == 0 || r.layout.planar || r.subs.iter().any(Sub::busy)
        {
            return None;
        }
        let [_, _, start, count, layer, layers] = info.desc;
        let mut batch = Vec::new();
        for i in layer..layer + layers {
            for l in start + 1..start + count {
                let to = i * r.levels + l;
                let from = to - 1;
                batch.push(Blit {
                    source: r.subs[from as usize].full(),
                    dest: r.subs[to as usize].full(),
                    from,
                    to,
                    src_format: info.format,
                    dst_format: info.format,
                    effects: Effects {
                        linear: true,
                        ..Default::default()
                    },
                });
            }
        }
        Some(batch)
    }) else {
        return;
    };
    submit(ctx, move || {
        let _keep_alive = &owner;
        for item in &batch {
            let hr = item.run(info.resource, info.resource);
            if hr < 0 {
                return hr;
            }
        }
        S_OK
    });
}
