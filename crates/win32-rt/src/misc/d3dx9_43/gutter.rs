// SPDX-License-Identifier: LGPL-2.1-or-later
// Interface layout and IID from Wine 12.0-rc2 include/d3dx9mesh.h,
// Copyright (C) 2009 David Adam, 2010 Tony Wasserka. See LICENSE-LGPL-2.1.
//! CPU gutter maps for meshes with a normalized TEXCOORD0 parameterization.
//! Wine declares the factory but does not implement it. Microsoft specifies
//! classes, nearest-edge projection and which classes feed resampling:
//! <https://learn.microsoft.com/windows/win32/direct3d9/id3dxtexturegutterhelper>
//! The edge tie-break and class-4 selection below are local choices.

use super::checked_range;
use super::fill::TextureLevel;
use super::mesh::TYPE_SIZE;
use super::mesh_cpu::{reserve, Mesh};
use super::mesh_object::{unpack, MAX_BUFFER};
use super::mesh_parts::Geometry;
use super::prt::Interface;
use super::requirements::{Channel, Format, MAX_LOCKED_BYTES};
use super::surface_load::{run, Hr, Pixels, Span, Transfer, NONE};
use super::D3DERR_INVALIDCALL;
use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_helper, register_vtable_once, write_null_out,
    ComObj, Guid,
};
use crate::types::{E_OUTOFMEMORY, HRESULT};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

type Object = *mut c_void;
type Point = [f64; 2];
type This = *mut ComObj<Mutex<Arc<Map>>>;
const IID_GUTTER: Guid = guid("838f01ec-9729-4527-aadb-df70ade7fea9");
const INSIDE: u8 = 1;
const GUTTER: u8 = 2;
const FULL_SAMPLE: u8 = 4;
const TEXCOORD: u32 = 5;

#[derive(Clone, Copy)]
struct Texel {
    face: u32,
    bary: [f32; 2],
    point: [f32; 2],
    class: u8,
}

struct Map {
    size: [u32; 2],
    texels: Vec<Texel>,
}

fn coordinates(geometry: &Geometry, usage: u32, index: u32) -> Hr<Vec<Point>> {
    if usage > 13 || index > 15 {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut fields = geometry
        .layout
        .attributes()
        .iter()
        .filter(|e| u32::from(e.usage) == usage && u32::from(e.usage_index) == index);
    let e = fields.next().ok_or(D3DERR_INVALIDCALL)?;
    if fields.next().is_some() || e.method != 0 || e.elem_type == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    let offset = usize::from(e.offset);
    let end = offset + usize::from(TYPE_SIZE[e.elem_type as usize]);
    let count = geometry.vertices.len() / geometry.layout.stride;
    if count > MAX_BUFFER / size_of::<Point>() {
        return Err(E_OUTOFMEMORY);
    }
    let mut points = reserve(count)?;
    for v in geometry.vertices.chunks_exact(geometry.layout.stride) {
        let [u, v, _, _] = unpack(e.elem_type, &v[offset..end])?;
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return Err(D3DERR_INVALIDCALL);
        }
        points.push([u as f64, v as f64]);
    }
    Ok(points)
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}
fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
fn cross(a: Point, b: Point) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

// Points and distances are measured in texels, not normalized UVs. The
// first two weights refer to the first two vertices in the index buffer.
fn project(t: [Point; 3], area: f64, p: Point) -> (f64, Point, Point) {
    let [a, b, c] = t.map(|q| sub(q, p));
    let (u, v, w) = (cross(b, c) / area, cross(c, a) / area, cross(a, b) / area);
    if u >= 0.0 && v >= 0.0 && w >= 0.0 {
        return (0.0, p, [u, v]);
    }
    let mut nearest = (f64::INFINITY, [0.0; 2], [0.0; 2]);
    for i in 0..3 {
        let j = (i + 1) % 3;
        let edge = sub(t[j], t[i]);
        let s = (dot(sub(p, t[i]), edge) / dot(edge, edge)).clamp(0.0, 1.0);
        let q = [t[i][0] + s * edge[0], t[i][1] + s * edge[1]];
        let d = sub(p, q);
        let r2 = dot(d, d);
        if r2 < nearest.0 {
            let mut weights = [0.0; 3];
            weights[i] = 1.0 - s;
            weights[j] = s;
            nearest = (r2, q, [weights[0], weights[1]]);
        }
    }
    nearest
}

// A clamped, bilinear footprint. Class 2 must never read another generated
// texel or an unused texel. Renormalizing the surviving weights avoids a
// dark fringe along edges with only a partial footprint.
#[derive(Clone, Copy)]
struct Taps([(usize, f64); 4]);

impl Taps {
    fn new([width, height]: [u32; 2], point: Point) -> Self {
        let axis = |v: f64, n: u32| {
            let v = (v - 0.5).clamp(0.0, f64::from(n - 1));
            let i = v as usize;
            (i, (i + 1).min(n as usize - 1), v - i as f64)
        };
        let (x0, x1, u) = axis(point[0], width);
        let (y0, y1, v) = axis(point[1], height);
        let at = |x, y| y * width as usize + x;
        Self([
            (at(x0, y0), (1.0 - u) * (1.0 - v)),
            (at(x1, y0), u * (1.0 - v)),
            (at(x0, y1), (1.0 - u) * v),
            (at(x1, y1), u * v),
        ])
    }

    fn blend<const N: usize>(self, mut read: impl FnMut(usize) -> [f32; N]) -> [f32; N] {
        let mut sum = [0.0f64; N];
        for (i, w) in self.0 {
            if w == 0.0 {
                continue;
            }
            let values = read(i);
            for (s, v) in sum.iter_mut().zip(values) {
                *s += w * f64::from(v);
            }
        }
        sum.map(|v| v as f32)
    }
}

impl Map {
    fn raster(size: [u32; 2], gutter: f32, geometry: &Geometry) -> Hr<Self> {
        if size.contains(&0) || !gutter.is_finite() || gutter < 1.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let count = size[0] as usize * size[1] as usize;
        if count > MAX_BUFFER / (size_of::<Texel>() + size_of::<f64>()) {
            return Err(E_OUTOFMEMORY);
        }
        let mut points = coordinates(geometry, TEXCOORD, 0)?;
        let [width, height] = size.map(f64::from);
        for uv in &mut points {
            uv[0] *= width;
            uv[1] *= height;
        }
        let radius = f64::from(gutter);
        let mut texels = reserve(count)?;
        let mut distances = reserve(count)?;
        texels.resize(
            count,
            Texel {
                face: u32::MAX,
                bary: [0.0; 2],
                point: [0.0; 2],
                class: 0,
            },
        );
        distances.resize(count, f64::INFINITY);
        // Limit the total candidate tests, including overlapping or very
        // long thin triangles. No partially populated map is published.
        let mut budget = 64usize * 1024 * 1024;
        for (face, indices) in geometry.faces.iter().enumerate() {
            let t = indices.map(|i| points[i as usize]);
            let area = cross(sub(t[1], t[0]), sub(t[2], t[0]));
            if area == 0.0 {
                continue;
            }
            let bounds = |k: usize| {
                let c = t.map(|p| p[k]);
                let low = c[0].min(c[1]).min(c[2]) - radius;
                let high = c[0].max(c[1]).max(c[2]) + radius;
                low.floor().max(0.0) as usize..high.ceil().min(size[k] as f64) as usize
            };
            let (xs, ys) = (bounds(0), bounds(1));
            budget = budget
                .checked_sub(xs.len() * ys.len())
                .ok_or(E_OUTOFMEMORY)?;
            for y in ys {
                for x in xs.clone() {
                    let i = y * size[0] as usize + x;
                    if distances[i] == 0.0 {
                        continue;
                    }
                    let p = [x as f64 + 0.5, y as f64 + 0.5];
                    let (d, point, bary) = project(t, area, p);
                    // Faces sharing an edge resolve to the earlier index.
                    if d > radius * radius || d >= distances[i] {
                        continue;
                    }
                    distances[i] = d;
                    texels[i] = Texel {
                        face: face as u32,
                        bary: bary.map(|v| v as f32),
                        point: point.map(|v| v as f32),
                        class: if d == 0.0 { INSIDE } else { GUTTER },
                    };
                }
            }
        }
        if !texels.iter().any(|p| p.class != 0) {
            return Err(D3DERR_INVALIDCALL);
        }
        // A small chart may not cover any texel centers. Preserve a real
        // sample where the nearest edge has no interior bilinear support.
        // Only class 1 participates in this test, so scan order is immaterial.
        for i in 0..count {
            let p = texels[i];
            if p.class != GUTTER {
                continue;
            }
            let taps = Taps::new(size, p.point.map(f64::from));
            if !taps
                .0
                .iter()
                .any(|&(j, w)| w > 0.0 && texels[j].class == INSIDE && texels[j].face == p.face)
            {
                texels[i].class = FULL_SAMPLE;
            }
        }
        Ok(Self { size, texels })
    }

    fn taps(&self, p: Texel) -> Hr<Taps> {
        if !p
            .point
            .iter()
            .zip(self.size)
            .all(|(&v, n)| (0.0..=n as f32).contains(&v))
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut taps = Taps::new(self.size, p.point.map(f64::from));
        let mut total = 0.0;
        for (i, w) in &mut taps.0 {
            let src = self.texels[*i];
            if src.face != p.face || !matches!(src.class, INSIDE | FULL_SAMPLE) {
                *w = 0.0;
            }
            total += *w;
        }
        if total == 0.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        for (_, w) in &mut taps.0 {
            *w /= total;
        }
        Ok(taps)
    }

    fn validate_gutters(&self) -> Hr<()> {
        for &p in &self.texels {
            if p.class == GUTTER {
                self.taps(p)?;
            }
        }
        Ok(())
    }

    unsafe fn apply(&self, data: *mut f32, stride: u32, size: [u32; 2]) -> Hr<()> {
        if size != self.size || stride == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let stride = stride as usize;
        let count = self
            .texels
            .len()
            .checked_mul(stride)
            .filter(|n| *n <= MAX_LOCKED_BYTES / size_of::<f32>())
            .ok_or(D3DERR_INVALIDCALL)?;
        checked_range(data, count, false)?;
        checked_range(data, count, true)?;
        // A malformed caller-set map must not partially update the buffer.
        self.validate_gutters()?;
        for (i, &p) in self.texels.iter().enumerate() {
            if p.class != GUTTER {
                continue;
            }
            let taps = self.taps(p)?;
            for k in 0..stride {
                let [v] = taps.blend(|j| [data.add(j * stride + k).read_unaligned()]);
                data.add(i * stride + k).write_unaligned(v);
            }
        }
        Ok(())
    }
}

// Arc snapshots let a caller's LockRect, GetDeclaration, or LockBuffer
// implementation call back into the same helper without a held mutex.
unsafe fn state<'a>(this: This) -> Hr<MutexGuard<'a, Arc<Map>>> {
    if this.is_null() || !this.is_aligned() {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner()))
}

unsafe fn snapshot(this: This) -> Hr<Arc<Map>> {
    Ok(Arc::clone(&*state(this)?))
}

pub(super) unsafe fn create(
    width: u32,
    height: u32,
    mesh: Object,
    gutter_size: f32,
    out: *mut Object,
) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        write_null_out(out);
        if width == 0 || height == 0 || !gutter_size.is_finite() || gutter_size < 1.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let geometry = Geometry::read_base(Mesh(mesh))?;
        let map = Map::raster([width, height], gutter_size, &geometry)?;
        checked_range(out, 1, true)?;
        out.write_unaligned(ComObj::new(vtable(), Mutex::new(Arc::new(map))).cast());
        Ok(())
    })
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_helper(this, iid, out, &[IID_GUTTER])
}

unsafe extern "win64" fn width(this: This) -> u32 {
    state(this).map_or(0, |v| v.size[0])
}
unsafe extern "win64" fn height(this: This) -> u32 {
    state(this).map_or(0, |v| v.size[1])
}

unsafe extern "win64" fn apply_float(
    this: This,
    data: *mut f32,
    stride: u32,
    width: u32,
    height: u32,
) -> HRESULT {
    run(|| snapshot(this)?.apply(data, stride, [width, height]))
}

unsafe extern "win64" fn apply_prt(this: This, buffer: Object) -> HRESULT {
    run(|| {
        let map = snapshot(this)?;
        let b = Interface(buffer);
        let count = map.texels.len() as u32;
        if b.get(6)? == 0 || b.get(3)? != count || [b.get(7)?, b.get(8)?] != map.size {
            return Err(D3DERR_INVALIDCALL);
        }
        let stride = b
            .get(4)?
            .checked_mul(b.get(5)?)
            .filter(|&v| v > 0)
            .ok_or(D3DERR_INVALIDCALL)?;
        b.with_lock(
            10,
            null_mut::<f32>(),
            |out| [0, count as u64, out as u64, 0],
            |p| map.apply(p, stride, map.size),
        )
    })
}

fn writable(level: TextureLevel) -> Hr<Format> {
    let format = level.layout.format;
    Format::color_layout(format.code).ok_or_else(|| {
        // A shared block could change neighboring non-gutter samples.
        log::warn!(
            "ID3DXTextureGutterHelper needs individually writable color texels, got format {:#x}",
            format.code
        );
        D3DERR_INVALIDCALL
    })
}

impl Map {
    // Copies only the requested class, leaving unused texels, existing
    // full samples and any pitch padding bit-for-bit intact.
    unsafe fn write_pixels(
        &self,
        dst: *mut u8,
        span: Span,
        input: &Pixels,
        output: Format,
        mut transform: impl FnMut(Texel) -> Hr<Option<Taps>>,
    ) -> Hr<()> {
        checked_range(dst, span.end, true)?;
        let transfer = Transfer::new(input, output, [[0; 4]; 256], NONE, 0)?;
        let width = self.size[0] as usize;
        for (i, &p) in self.texels.iter().enumerate() {
            let Some(taps) = transform(p)? else {
                continue;
            };
            let (x, y) = (i % width, i / width);
            let rgba = taps.blend(|j| transfer.sample(j % width, j / width));
            let bytes = transfer.encode(rgba, x, y);
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                dst.add(span.offset + y * span.pitch + x * output.bytes),
                output.bytes,
            );
        }
        Ok(())
    }
}

unsafe extern "win64" fn apply_texture(this: This, texture: Object) -> HRESULT {
    run(|| {
        let map = snapshot(this)?;
        let level = TextureLevel::describe(texture, 0)?;
        if level.dimensions != map.size {
            return Err(D3DERR_INVALIDCALL);
        }
        let output = writable(level)?;
        map.validate_gutters()?;
        level.map(texture, 0, false, |p, span, rect| {
            let pixels = Pixels {
                layout: level.layout,
                rect,
                pitch: span.row,
                data: span.snapshot(p)?,
            };
            map.write_pixels(p, span, &pixels, output, |texel| {
                if texel.class == GUTTER {
                    map.taps(texel).map(Some)
                } else {
                    Ok(None)
                }
            })
        })
    })
}

unsafe extern "win64" fn resample(
    this: This,
    src: Object,
    mesh: Object,
    usage: u32,
    index: u32,
    dst: Object,
) -> HRESULT {
    run(|| {
        let map = snapshot(this)?;
        let source = TextureLevel::describe(src, 0)?;
        let target = TextureLevel::describe(dst, 0)?;
        if source.dimensions != map.size || target.dimensions != map.size {
            return Err(D3DERR_INVALIDCALL);
        }
        let output = writable(target)?;
        if source.layout.format.rgb == Channel::Index {
            log::warn!("ID3DXTextureGutterHelper::ResampleTex has no palette for indexed input");
            return Err(D3DERR_INVALIDCALL);
        }
        let geometry = Geometry::read_base(Mesh(mesh))?;
        if (usage, index) != (TEXCOORD, 0) {
            // TEXCOORD0 carries the new parameterization in this mesh.
            coordinates(&geometry, TEXCOORD, 0)?;
        }
        let original = coordinates(&geometry, usage, index)?;
        for texel in &map.texels {
            if texel.class == 0 {
                continue;
            }
            let [u, v] = texel.bary;
            if texel.face as usize >= geometry.faces.len()
                || !(u >= 0.0 && v >= 0.0 && u + v <= 1.0 + f32::EPSILON)
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        // Snapshot before locking the destination. This also permits
        // resampling between aliased surfaces and propagates unlock errors.
        let input = source.map(src, 0, true, |p, span, rect| {
            Pixels::read(source.layout, rect, p, span)
        })?;
        target.map(dst, 0, false, |p, span, _| {
            map.write_pixels(p, span, &input, output, |texel| {
                if texel.class == 0 {
                    return Ok(None);
                }
                let [a, b, c] = geometry.faces[texel.face as usize].map(|i| original[i as usize]);
                let [u, v] = texel.bary.map(f64::from);
                let point = std::array::from_fn(|k| {
                    (u * a[k] + v * b[k] + (1.0 - u - v) * c[k]) * f64::from(map.size[k])
                });
                Ok(Some(Taps::new(map.size, point)))
            })
        })
    })
}

unsafe fn read_map<T: Copy>(this: This, out: *mut T, get: impl Fn(&Texel) -> T) -> Hr<()> {
    let map = snapshot(this)?;
    checked_range(out, map.texels.len(), true)?;
    for (i, p) in map.texels.iter().enumerate() {
        out.add(i).write_unaligned(get(p));
    }
    Ok(())
}

unsafe fn write_map<T: Copy>(
    this: This,
    data: *const T,
    valid: impl Fn(T) -> bool,
    set: impl Fn(&mut Texel, T),
) -> Hr<()> {
    let mut map = state(this)?;
    let count = map.texels.len();
    checked_range(data, count, false)?;
    let mut values = reserve(count)?;
    for i in 0..count {
        let value = data.add(i).read_unaligned();
        if !valid(value) {
            return Err(D3DERR_INVALIDCALL);
        }
        values.push(value);
    }
    if Arc::get_mut(&mut *map).is_none() {
        let mut texels = reserve(count)?;
        texels.extend_from_slice(&map.texels);
        *map = Arc::new(Map {
            size: map.size,
            texels,
        });
    }
    let current = Arc::get_mut(&mut *map).ok_or(D3DERR_INVALIDCALL)?;
    for (p, v) in current.texels.iter_mut().zip(values) {
        set(p, v);
    }
    Ok(())
}

// Map setters are independent. Class-zero entries may contain arbitrary
// face, barycentric and pixel data. Validate coordinates and indices when
// their class actually requires them in ApplyGutters or ResampleTex.
macro_rules! accessors {
    ($get:ident,$set:ident,$field:ident,$ty:ty,$valid:expr) => {
        unsafe extern "win64" fn $get(this: This, out: *mut $ty) -> HRESULT {
            run(|| read_map(this, out, |p| p.$field))
        }
        unsafe extern "win64" fn $set(this: This, data: *const $ty) -> HRESULT {
            run(|| write_map(this, data, $valid, |p, v| p.$field = v))
        }
    };
}

accessors!(get_faces, set_faces, face, u32, |_| true);
accessors!(get_bary, set_bary, bary, [f32; 2], |_| true);
accessors!(get_points, set_points, point, [f32; 2], |_| true);
accessors!(get_classes, set_classes, class, u8, |v| matches!(
    v,
    0 | INSIDE | GUTTER | FULL_SAMPLE
));

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID_GUTTER, "ID3DXTextureGutterHelper");
        [
            query as *const () as usize,
            com_add_ref::<Mutex<Arc<Map>>> as *const () as usize,
            com_release::<Mutex<Arc<Map>>> as *const () as usize,
            width as *const () as usize,
            height as *const () as usize,
            apply_float as *const () as usize,
            apply_texture as *const () as usize,
            apply_prt as *const () as usize,
            resample as *const () as usize,
            get_faces as *const () as usize,
            get_bary as *const () as usize,
            get_points as *const () as usize,
            get_classes as *const () as usize,
            set_faces as *const () as usize,
            set_bary as *const () as usize,
            set_points as *const () as usize,
            set_classes as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::super::filter::tests::fixture;
    use super::super::image::{D3DFMT_DXT5, D3DFMT_P8};
    use super::super::mesh::Layout;
    use super::super::mesh_object::{tests::TestDevice, Interface as Owner};
    use super::super::prt::create_buffer_tex;
    use super::super::requirements::Kind;
    use super::super::surface_load::Layout as PixelLayout;
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw, IID_IUnknown};
    use crate::types::{E_FAIL, E_NOINTERFACE, S_OK};
    use std::ptr::addr_of_mut;

    // XYZ, new TEXCOORD0, original horizontally mirrored TEXCOORD1.
    fn chart(low: f32, high: f32, square: bool) -> Geometry {
        let layout = unsafe { Layout::from_fvf(0x202).unwrap() };
        let mut vertices = Vec::new();
        for [x, y] in [[low, low], [high, low], [low, high], [high, high]] {
            for value in [x, y, 0.0, x, y, 1.0 - x, y] {
                vertices.extend_from_slice(&value.to_le_bytes());
            }
        }
        let mut faces = vec![[0, 1, 2]];
        if square {
            faces.push([2, 1, 3]);
        }
        Geometry {
            layout,
            vertices,
            attributes: vec![0; faces.len()],
            faces,
            options: 0x110,
        }
    }

    unsafe fn helper(square: bool) -> This {
        let mut device = TestDevice::new();
        let geometry = if square {
            chart(0., 1., true)
        } else {
            chart(0.25, 0.75, false)
        };
        let owner = geometry.create(device.ptr(), 0x110).unwrap();
        let mut out = null_mut();
        assert_eq!(create(4, 4, owner.ptr(), 1.0, &mut out), S_OK);
        drop(owner);
        assert_eq!(device.refs(), 1);
        out.cast()
    }

    unsafe fn slot(obj: Object, index: usize, args: &[u64]) -> HRESULT {
        com_call_slot_raw(obj, index, args).unwrap() as HRESULT
    }

    #[test]
    fn map_projects_to_nearest_edge_and_reports_first_two_weights() {
        unsafe {
            let this = helper(false);
            let mut other = null_mut();
            for iid in [IID_IUnknown, IID_GUTTER] {
                assert_eq!(com_call_qi(this.cast(), &iid, &mut other), S_OK);
                assert_eq!(other, this.cast());
                assert_eq!(com_call_release(other), 1);
            }
            let bad = guid("00000000-0000-0000-0000-000000000001");
            assert_eq!(com_call_qi(this.cast(), &bad, &mut other), E_NOINTERFACE);
            assert!(other.is_null());
            assert_eq!(slot(this.cast(), 3, &[]), 4);
            assert_eq!(slot(this.cast(), 4, &[]), 4);
            let mut faces = [u32::MAX; 16];
            let mut bary = [[0.0f32; 2]; 16];
            let mut points = [[0.0f32; 2]; 16];
            let mut classes = [0u8; 16];
            for (n, p) in [
                faces.as_mut_ptr() as u64,
                bary.as_mut_ptr() as u64,
                points.as_mut_ptr() as u64,
                classes.as_mut_ptr() as u64,
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(slot(this.cast(), 9 + n, &[p]), S_OK);
                assert_eq!(slot(this.cast(), 9 + n, &[0]), D3DERR_INVALIDCALL);
            }
            assert_eq!(
                [classes[5], classes[4], classes[10], classes[15]],
                [1, 2, 2, 0]
            );
            assert_eq!([faces[4], faces[5], faces[10]], [0; 3]);
            assert_eq!(bary[5], [0.5, 0.25]);
            assert_eq!(bary[4], [0.75, 0.0]);
            assert_eq!(bary[10], [0.0, 0.5]);
            assert_eq!(points[5], [1.5, 1.5]);
            assert_eq!(points[4], [1.0, 1.5]);
            assert_eq!(points[10], [2.0, 2.0]);
            assert_eq!(com_call_release(this.cast()), 0);
        }
    }

    #[test]
    fn class_four_preserves_samples_on_subpixel_faces_and_invalid_inputs_fail() {
        let tiny = chart(0.125, 0.16, false);
        let map = Map::raster([8, 4], 1.0, &tiny).unwrap();
        assert!(map.texels.iter().any(|p| p.class == FULL_SAMPLE));
        assert!(map
            .texels
            .iter()
            .all(|p| matches!(p.class, 0 | FULL_SAMPLE)));
        for invalid in [0., 0.999, -1., f32::NAN, f32::INFINITY] {
            assert_eq!(
                Map::raster([4, 4], invalid, &tiny).err(),
                Some(D3DERR_INVALIDCALL)
            );
        }
        assert_eq!(
            Map::raster([u32::MAX; 2], 1.0, &tiny).err(),
            Some(E_OUTOFMEMORY)
        );
        for geometry in [
            chart(-1., 1., true),
            chart(0., 0., true),
            chart(0., f32::NAN, true),
        ] {
            assert_eq!(
                Map::raster([4, 4], 1.0, &geometry).err(),
                Some(D3DERR_INVALIDCALL)
            );
        }
        unsafe {
            let mut out = std::ptr::dangling_mut::<c_void>();
            assert_eq!(create(4, 4, null_mut(), 1.0, &mut out), D3DERR_INVALIDCALL);
            assert!(out.is_null());
            assert_eq!(
                create(4, 4, null_mut(), 1.0, null_mut()),
                D3DERR_INVALIDCALL
            );
        }
    }

    #[test]
    fn float_gutters_use_only_full_samples_and_preserve_unaligned_guards() {
        unsafe {
            let this = helper(false);
            let mut raw = [0xcdu8; 130];
            let data = raw.as_mut_ptr().add(1).cast::<[f32; 2]>();
            for i in 0..16 {
                data.add(i).write_unaligned([i as f32, (i * i) as f32]);
            }
            for args in [
                [0, 2, 4, 4],
                [data as u64, 0, 4, 4],
                [data as u64, 2, 3, 4],
                [data as u64, u32::MAX as u64, 4, 4],
            ] {
                assert_eq!(slot(this.cast(), 5, &args), D3DERR_INVALIDCALL);
            }
            assert_eq!(slot(this.cast(), 5, &[data as u64, 2, 4, 4]), S_OK);
            assert_eq!(data.add(4).read_unaligned(), [5., 25.]);
            assert_eq!(data.add(5).read_unaligned(), [5., 25.]);
            assert_eq!(data.add(10).read_unaligned(), [20. / 3., 142. / 3.]);
            assert_eq!(data.add(15).read_unaligned(), [15., 225.]);
            assert_eq!(raw[0], 0xcd);
            assert_eq!(raw[129], 0xcd);
            assert_eq!(com_call_release(this.cast()), 0);
        }
    }

    #[test]
    fn setters_keep_independent_snapshots_and_reject_invalid_stencils_before_writes() {
        unsafe {
            let this = helper(true);
            let old = snapshot(this).unwrap();
            let faces = [0u32; 16];
            let bary = [[0.25f32, 0.5]; 16];
            let mut points = [[0.5f32, 0.5]; 16];
            let mut classes = [0u8; 16];
            classes[..4].copy_from_slice(&[4, 2, 2, 3]);
            assert_eq!(set_classes(this, classes.as_ptr()), D3DERR_INVALIDCALL);
            assert!(snapshot(this)
                .unwrap()
                .texels
                .iter()
                .all(|p| p.class == INSIDE));
            classes[3] = INSIDE;
            points[2] = [1.5, 0.5];
            for (n, p) in [
                faces.as_ptr() as u64,
                bary.as_ptr() as u64,
                points.as_ptr() as u64,
                classes.as_ptr() as u64,
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(slot(this.cast(), 13 + n, &[0]), D3DERR_INVALIDCALL);
                assert_eq!(slot(this.cast(), 13 + n, &[p]), S_OK);
            }
            assert!(old.texels.iter().all(|p| p.class == INSIDE));
            let mut values = [1.0f32; 16];
            values[0] = 7.;
            values[3] = 13.;
            assert_eq!(
                apply_float(this, values.as_mut_ptr(), 1, 4, 4),
                D3DERR_INVALIDCALL
            );
            assert_eq!(values[1], 1.);
            points[2] = [3.5, 0.5];
            assert_eq!(set_points(this, points.as_ptr()), S_OK);
            assert_eq!(apply_float(this, values.as_mut_ptr(), 1, 4, 4), S_OK);
            assert_eq!(values[..5], [7., 7., 13., 13., 1.]);
            let mut copy = [0xcdu8; 130];
            let out = copy.as_mut_ptr().add(1).cast::<[f32; 2]>();
            assert_eq!(get_bary(this, out), S_OK);
            for i in 0..16 {
                assert_eq!(out.add(i).read_unaligned(), bary[i]);
            }
            assert_eq!((copy[0], copy[129]), (0xcd, 0xcd));
            assert_eq!(com_call_release(this.cast()), 0);
        }
    }

    #[test]
    fn texture_gutters_modify_only_level_zero_and_propagate_lock_and_unlock_errors() {
        unsafe {
            let this = helper(false);
            let (mut tex, mut mips) = fixture(Kind::Texture, 4);
            let t = addr_of_mut!(tex).cast();
            for i in 0..16 {
                mips[0].bytes[i] = (3 * i) as u8;
            }
            assert_eq!(slot(this.cast(), 6, &[t as u64]), S_OK);
            assert_eq!(mips[0].bytes[4], 15);
            assert_eq!(mips[0].bytes[10], 20);
            assert_eq!(mips[0].bytes[15], 45);
            assert_eq!(mips[0].bytes[16], 0xcc);
            assert_eq!((mips[0].writes, mips[0].unlocks, mips[0].refs), (1, 1, 0));
            assert_eq!(mips[1].writes, 0);
            for fail in [13, 14] {
                mips[0].fail = fail;
                assert_eq!(apply_texture(this, t), E_FAIL);
                assert_eq!(mips[0].writes, mips[0].unlocks);
                assert_eq!(mips[0].refs, 0);
            }
            mips[0].dims = [2, 2, 1];
            assert_eq!(apply_texture(this, t), D3DERR_INVALIDCALL);
            for code in [D3DFMT_P8, D3DFMT_DXT5] {
                let level = TextureLevel {
                    dimensions: [4, 4],
                    layout: PixelLayout::get(code).unwrap(),
                };
                assert_eq!(writable(level).err(), Some(D3DERR_INVALIDCALL));
            }
            assert_eq!(com_call_release(this.cast()), 0);
        }
    }

    #[test]
    fn resampling_uses_original_parameterization_and_validates_maps_first() {
        unsafe {
            let this = helper(true);
            let mut device = TestDevice::new();
            let owner: Owner = chart(0., 1., true).create(device.ptr(), 0x110).unwrap();
            let (mut src, mut input) = fixture(Kind::Texture, 4);
            let (mut dst, output) = fixture(Kind::Texture, 4);
            for i in 0..16 {
                input[0].bytes[i] = i as u8;
            }
            let s = addr_of_mut!(src).cast();
            let d = addr_of_mut!(dst).cast();
            let mesh = owner.ptr();
            assert_eq!(resample(this, s, mesh, 5, 2, d), D3DERR_INVALIDCALL);
            assert_eq!(
                slot(this.cast(), 8, &[s as u64, mesh as u64, 5, 1, d as u64]),
                S_OK
            );
            assert_eq!(
                output[0].bytes[..16],
                [3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12]
            );
            assert_eq!((input[0].reads, output[0].writes), (1, 1));
            assert_eq!((input[0].refs, output[0].refs), (0, 0));
            assert_eq!(resample(this, s, mesh, 5, 1, s), S_OK);
            assert_eq!(input[0].bytes[..16], output[0].bytes[..16]);
            assert_eq!(set_faces(this, [3u32; 16].as_ptr()), S_OK);
            assert_eq!(resample(this, s, mesh, 5, 1, d), D3DERR_INVALIDCALL);
            assert_eq!(set_faces(this, [0u32; 16].as_ptr()), S_OK);
            assert_eq!(set_bary(this, [[f32::NAN, 0.0]; 16].as_ptr()), S_OK);
            assert_eq!(resample(this, s, mesh, 5, 1, d), D3DERR_INVALIDCALL);
            assert_eq!(output[0].writes, 1);
            assert_eq!(com_call_release(this.cast()), 0);
        }
    }

    #[test]
    fn actual_prt_texture_lock_and_attachment_use_all_coefficients_and_channels() {
        unsafe {
            let this = helper(false);
            let mut b = null_mut();
            assert_eq!(create_buffer_tex(4, 4, 2, 3, &mut b), S_OK);
            let mut data = null_mut::<f32>();
            let lock = |p: *mut *mut f32| slot(b, 10, &[0, 16, p as u64]);
            assert_eq!(lock(&mut data), S_OK);
            for i in 0..96 {
                data.add(i).write_unaligned(i as f32);
            }
            assert_eq!(apply_prt(this, b), D3DERR_INVALIDCALL);
            assert_eq!(slot(b, 11, &[]), S_OK);
            assert_eq!(slot(this.cast(), 7, &[b as u64]), S_OK);
            assert_eq!(lock(&mut data), S_OK);
            for i in 0..6 {
                assert_eq!(data.add(6 * 4 + i).read_unaligned(), (6 * 5 + i) as f32);
                assert_eq!(data.add(6 * 10 + i).read_unaligned(), (40 + i) as f32);
                data.add(6 * 4 + i).write_unaligned(-1.);
            }
            assert_eq!(slot(b, 11, &[]), S_OK);
            assert_eq!(slot(b, 14, &[this as u64]), S_OK);
            assert_eq!(com_call_release(this.cast()), 1);
            assert_eq!(slot(b, 16, &[]), S_OK);
            assert_eq!(lock(&mut data), S_OK);
            assert_eq!(data.add(6 * 4 + 5).read_unaligned(), 35.);
            assert_eq!(slot(b, 11, &[]), S_OK);
            assert_eq!(slot(b, 15, &[]), S_OK);
            assert_eq!(com_call_release(b), 0);
        }
    }
}
