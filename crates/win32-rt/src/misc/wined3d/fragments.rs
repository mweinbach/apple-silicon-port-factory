//! Single-sample CPU render-target stage. Numeric state IDs and descriptor
//! layouts follow Wine 12 include/wine/wined3d.h (LGPL-2.1-or-later).
use super::*;

fn compare<T: PartialOrd>(func: u32, lhs: T, rhs: T) -> bool {
    match func {
        2 => lhs < rhs,
        3 => lhs == rhs,
        4 => lhs <= rhs,
        5 => lhs > rhs,
        6 => lhs != rhs,
        7 => lhs >= rhs,
        8 => true,
        _ => false,
    }
}

struct Plane {
    view: ViewInfo,
    area: Region,
    pixels: Sub,
}
impl Plane {
    fn open(view: ViewInfo) -> Result<Self, i32> {
        let (first, area) = access::<Resource, _>(view.resource, |r| {
            let sub = r.subs.get(view.sub as usize)?;
            if !r.texture()
                || r.layout.planar
                || r.layout.bw != 1
                || view.desc[5] != 1
                || sub.busy()
                || !sub.available(true)
                || r.layout.bytes != layout(view.format)?.bytes
            {
                return None;
            }
            let z = if r.desc.kind == 4 { view.desc[4] } else { 0 };
            Some((view.sub, [0, 0, view.width, view.height, z, z + 1]))
        })
        .flatten()
        .ok_or(INVALID)?;
        let pixels = capture(view.resource, first, area)?;
        Ok(Self { view, area, pixels })
    }
    fn finish(&self) -> Result<(), i32> {
        match upload_owned(self.view.resource, self.view.sub, self.area, &self.pixels) {
            S_OK => Ok(()),
            hr => Err(hr),
        }
    }
}
struct Depth {
    plane: Plane,
    state: [u32; 14],
    reference: u32,
    bytes: usize,
    depth: u128,
    stencil: u32,
    shift: u32,
    float: bool,
}
impl Depth {
    fn open(view: ViewInfo, mut state: [u32; 14], reference: u32) -> Result<Self, i32> {
        let (depth_bits, stencil_bits, shift, float) = depth_layout(view.format)?;
        if state[0] > 1 {
            return Err(NOT_AVAILABLE);
        }
        if view.desc[1] & 0x20 != 0 {
            state[1] = 0;
        }
        if view.desc[1] & 0x40 != 0 {
            state[5] = 0;
        }
        if stencil_bits == 0 {
            state[3] = 0;
        }
        Ok(Self {
            plane: Plane::open(view)?,
            state,
            reference,
            bytes: layout(view.format).ok_or(INVALID)?.bytes as usize,
            depth: (1u128 << depth_bits) - 1,
            stencil: (1 << stencil_bits) - 1,
            shift,
            float,
        })
    }
    fn test(&self, x: u32, y: u32, z: f32, front: bool) -> bool {
        let addr = texel(&self.plane.pixels, self.bytes, x, y, 0);
        let old = unsafe { load_texel(addr, self.bytes) };
        let stencil = (old >> self.shift) as u32 & self.stencil;
        let s = &self.state;
        let face = if front { &s[6..10] } else { &s[10..14] };
        let read_mask = s[4] & self.stencil;
        let stencil_pass =
            s[3] == 0 || compare(face[3], self.reference & read_mask, stencil & read_mask);
        let z = z.clamp(0., 1.);
        let depth = if self.float {
            z.to_bits() as u128
        } else {
            (f64::from(z) * self.depth as f64).round_ties_even() as u128
        };
        let depth_pass = s[0] == 0
            || if self.float {
                compare(s[2], z, f32::from_bits(old as u32))
            } else {
                compare(s[2], depth, old & self.depth)
            };
        let mut new = old;
        if s[3] != 0 {
            let op = face[if !stencil_pass {
                0
            } else if !depth_pass {
                1
            } else {
                2
            }];
            let value = match op {
                2 => 0,
                3 => self.reference,
                4 => (stencil + 1).min(self.stencil),
                5 => stencil.saturating_sub(1),
                6 => !stencil,
                7 => stencil + 1,
                8 => stencil.wrapping_sub(1),
                _ => stencil,
            };
            let mask = self.stencil & s[5];
            new =
                (old & !((mask as u128) << self.shift)) | (((value & mask) as u128) << self.shift);
        }
        if stencil_pass && depth_pass && s[0] != 0 && s[1] != 0 {
            new = (new & !self.depth) | depth;
        }
        if new != old {
            unsafe { store_texel(addr, self.bytes, new) };
        }
        stencil_pass && depth_pass
    }
}

fn blend(src: Color, dst: Color, constant: Color, state: [u32; 8]) -> Color {
    if state[0] == 0 {
        return src;
    }
    std::array::from_fn(|i| {
        let factor = |kind: u32| match kind {
            1 => 0.,
            2 => 1.,
            3 => src[i],
            4 => 1. - src[i],
            5 | 12 => src[3],
            6 | 13 => 1. - src[3],
            7 => dst[3],
            8 => 1. - dst[3],
            9 => dst[i],
            10 => 1. - dst[i],
            11 if i == 3 => 1.,
            11 => src[3].min(1. - dst[3]),
            14 => constant[i],
            15 => 1. - constant[i],
            _ => 0.,
        };
        let j = if i == 3 { 4 } else { 1 };
        let a = src[i] * factor(state[j]);
        let b = dst[i]
            * factor(match state[j] {
                12 => 6,
                13 => 5,
                _ => state[j + 1],
            });
        match state[j + 2] {
            2 => a - b,
            3 => b - a,
            4 => src[i].min(dst[i]),
            5 => src[i].max(dst[i]),
            _ => a + b,
        }
    })
}

pub(super) struct Fragments {
    target: Plane,
    codec: Codec,
    depth: Option<Depth>,
    blend: [u32; 8],
    write_mask: u128,
    factor: Color,
    alpha: Option<(u32, u32)>,
    specular: bool,
    fog: Option<Color>,
    pub bounds: Rect,
    pub vp: [f32; 6],
    pub raster: [u32; 9],
    pub flat: bool,
    pub stats: Statistics,
}
impl Fragments {
    pub fn new(p: &Pipeline) -> Result<Self, i32> {
        let b = &p.bindings;
        let target = b.get(Slot::Target(0)).and_then(|b| b.view).ok_or(INVALID)?;
        let codec = Codec::new(target.format).ok_or(NOT_AVAILABLE)?;
        let target = Plane::open(target)?;
        let raster = access::<Rasterizer, _>(b.handle(Slot::Rasterizer), |s| s.desc)
            .unwrap_or([3, 3, 0, 0, 0, 0, 1, 0, 0]);
        if !(1..=3).contains(&raster[0])
            || !(1..=3).contains(&raster[1])
            || raster[8] != 0
            || raster[3..6].iter().any(|&v| f32::from_bits(v) != 0.)
        {
            return Err(NOT_AVAILABLE);
        }
        let mut bounds = target.pixels.rect();
        let vp = p.viewports.first().copied().unwrap_or([
            0.,
            0.,
            bounds[2] as f32,
            bounds[3] as f32,
            0.,
            1.,
        ]);
        if !vp.iter().all(|v| v.is_finite() && v.abs() <= 65536.) || vp[2] <= 0. || vp[3] <= 0. {
            return Err(INVALID);
        }
        let area = [vp[0], vp[1], vp[0] + vp[2], vp[1] + vp[3]].map(|v| v.ceil() as i32);
        bounds = intersect(bounds, area).unwrap_or_default();
        if raster[7] != 0 {
            bounds = p
                .scissors
                .first()
                .and_then(|s| intersect(bounds, *s))
                .unwrap_or_default();
        }
        if p.mask & 1 == 0 {
            bounds = [0; 4];
        }
        let state = access::<DepthStencil, _>(b.handle(Slot::DepthStencil), |s| s.desc)
            .unwrap_or([1, 1, 2, 0, 255, 255, 1, 1, 1, 8, 1, 1, 1, 8]);
        let depth = if let Some(v) = b.get(Slot::DepthView).and_then(|b| b.view) {
            if v.width < target.view.width
                || v.height < target.view.height
                || v.resource == target.view.resource
            {
                return Err(INVALID);
            }
            Some(Depth::open(v, state, p.stencil)?)
        } else {
            None
        };
        let blend = access::<Blend, _>(b.handle(Slot::Blend), |s| {
            let mut desc = [0; 8];
            desc.copy_from_slice(&s.desc[2..10]);
            desc
        })
        .unwrap_or([0, 2, 1, 1, 2, 1, 1, 15]);
        if blend[0] != 0
            && ([1, 2, 4, 5].iter().any(|&i| !(1..=15).contains(&blend[i]))
                || [3, 6].iter().any(|&i| !(1..=5).contains(&blend[i])))
        {
            return Err(NOT_AVAILABLE);
        }
        let rs = p.legacy.as_ref().map(|s| &s.rs);
        let alpha = rs.filter(|s| s[15] != 0).map(|s| (s[25], s[24] & 255));
        let fog = rs.filter(|s| s[28] != 0).map(|s| {
            let [b, g, r, a] = s[34].to_le_bytes();
            [r, g, b, a].map(|v| f32::from(v) / 255.)
        });
        Ok(Self {
            target,
            codec,
            depth,
            blend,
            write_mask: codec.channel_mask(blend[7]),
            factor: p.factor,
            alpha,
            specular: rs.is_some_and(|s| s[29] != 0),
            fog,
            bounds,
            vp,
            raster,
            flat: rs.is_some_and(|s| s[9] == 1),
            stats: Statistics::default(),
        })
    }
    pub fn pixel(&mut self, x: i32, y: i32, z: f32, front: bool, mut src: Color, specular: Color) {
        if x < self.bounds[0] || x >= self.bounds[2] || y < self.bounds[1] || y >= self.bounds[3] {
            return;
        }
        self.stats.fragments += 1;
        if let Some((func, reference)) = self.alpha {
            if !compare(
                func,
                (src[3].clamp(0., 1.) * 255.).round_ties_even() as u32,
                reference,
            ) {
                return;
            }
        }
        let (x, y) = (x as u32, y as u32);
        if self.depth.as_ref().is_some_and(|d| !d.test(x, y, z, front)) {
            return;
        }
        self.stats.visible += 1;
        if self.write_mask == 0 {
            return;
        }
        for i in 0..3 {
            if self.specular {
                src[i] += specular[i];
            }
            if let Some(fog) = self.fog {
                src[i] = fog[i] + (src[i] - fog[i]) * specular[3];
            }
        }
        let addr = texel(&self.target.pixels, self.codec.size, x, y, 0);
        let old = unsafe { load_texel(addr, self.codec.size) };
        let dst = self.codec.decode(old);
        let raw = self.codec.encode(blend(src, dst, self.factor, self.blend));
        unsafe {
            store_texel(
                addr,
                self.codec.size,
                (raw & self.write_mask) | (old & !self.write_mask),
            )
        };
    }
    pub fn finish(self, device: usize) -> Result<(), i32> {
        if let Some(depth) = self.depth {
            depth.plane.finish()?;
        }
        self.target.finish()?;
        self.stats.publish(device);
        Ok(())
    }
}
