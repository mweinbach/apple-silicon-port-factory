// SPDX-License-Identifier: LGPL-2.1-or-later
//! D3DX9 per-triangle integrated metric tensors. The four public names are
//! stubs in Wine 12.0-rc2 dlls/d3dx9_26 through d3dx9_43. The signatures
//! follow include/d3dx9mesh.h and the Microsoft Learn D3DXComputeIMTFrom*
//! and LPD3DXIMTSIGNALCALLBACK / LPD3DXUVATLASCB documentation.
//!
//! Numerical conventions checked against Microsoft's UVAtlas project,
//! UVAtlas/isochart/{UVAtlas.cpp,imtcomputation.cpp,isochartutil.h}
//! (Copyright Microsoft Corporation, MIT). This implementation uses a
//! triangular lattice for procedural signals and integrates bilinear
//! derivatives with exact quadratic quadrature over clipped texel cells.

use super::filter;
use super::image::D3DFMT_A32B32G32R32F;
use super::mesh::{Layout as VertexLayout, TYPE_SIZE};
use super::mesh_cpu::{read_triangles, reserve, Mesh, BASE_LOCK_INDEX, BASE_LOCK_VERTEX};
use super::mesh_object::{unpack, MAX_BUFFER};
use super::requirements::{Channel, Kind};
use super::surface_load::{read_surface_checked, Layout, Transfer, NONE};
use super::{blob, checked_range, D3DERR_INVALIDCALL};
use crate::misc::d3d9::D3DVERTEXELEMENT9 as Element;
use crate::types::{E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};

type Hr<T> = Result<T, HRESULT>;
type Point = [f64; 2];
type Tensor = [f64; 3];
type Object = *mut c_void;
const WRAP_U: u32 = 1;
const WRAP_V: u32 = 2;
const READONLY: u32 = 0x10;
const E_ABORT: HRESULT = 0x8000_4004u32 as i32;
const ZERO: f64 = 1e-12;
const MAX_VALUES: usize = MAX_BUFFER / size_of::<f32>();

fn extent(rows: usize, width: usize) -> Hr<usize> {
    rows.checked_mul(width)
        .filter(|&n| n <= MAX_VALUES)
        .ok_or(E_OUTOFMEMORY)
}

fn finite(values: &[f32]) -> Hr<()> {
    if values.iter().any(|x| !x.is_finite()) {
        crate::report_boundary_nan(
            "D3DXComputeIMT",
            values.as_ptr() as usize,
            std::mem::size_of_val(values),
            "non-finite signal or coordinate",
        );
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Vertex {
    position: [f64; 3],
    uv: Point,
}

struct Geometry {
    vertices: Vec<Vertex>,
    triangles: Vec<[u32; 3]>,
}

fn attribute(decl: &VertexLayout, usage: u8, index: u8) -> Hr<Element> {
    let mut matches = decl
        .attributes()
        .iter()
        .copied()
        .filter(|e| e.usage == usage && e.usage_index == index);
    let elem = matches.next().ok_or(D3DERR_INVALIDCALL)?;
    if matches.next().is_some() || elem.method != 0 || (usage == 5 && elem.elem_type == 0) {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(elem)
}

fn field<const N: usize>(src: &[u8], element: Element) -> Hr<[f64; N]> {
    let start = element.offset as usize;
    let end = start + TYPE_SIZE[element.elem_type as usize] as usize;
    let values = unpack(element.elem_type, &src[start..end])?;
    finite(&values[..N])?;
    Ok(std::array::from_fn(|i| values[i] as f64))
}

impl Geometry {
    unsafe fn read(object: Object, uv_index: Option<u32>) -> Hr<Self> {
        let mesh = Mesh(object);
        let raw = mesh.declaration(false)?;
        let layout = VertexLayout::read(raw.as_ptr())?;
        let position = attribute(&layout, 0, 0)?;
        let uv = uv_index
            .map(|index| attribute(&layout, 5, index as u8))
            .transpose()?;
        let count = mesh.get(5)?;
        let faces = mesh.get(4)?;
        let wide = mesh.get(9)? & 1 != 0;
        let stride = mesh.get(8)? as usize;
        if count == 0 || faces == 0 || stride < layout.stride {
            return Err(D3DERR_INVALIDCALL);
        }
        if count as usize * stride > MAX_BUFFER
            || count as usize * size_of::<Vertex>() + faces as usize * 24 > MAX_BUFFER
        {
            return Err(E_OUTOFMEMORY);
        }
        // No locks or guest memory references survive into user callbacks.
        let triangles = mesh.with_buffer(BASE_LOCK_INDEX, READONLY, |data| {
            read_triangles(data.cast(), faces, count, wide)
        })?;
        let vertices = mesh.with_buffer(BASE_LOCK_VERTEX, READONLY, |data| {
            let bytes = count as usize * stride;
            checked_range(data, bytes, false)?;
            let mut vertices = reserve(count as usize)?;
            for row in std::slice::from_raw_parts(data, bytes).chunks_exact(stride) {
                vertices.push(Vertex {
                    position: field(row, position)?,
                    uv: match uv {
                        Some(e) => field(row, e)?,
                        None => [0.; 2],
                    },
                });
            }
            Ok(vertices)
        })?;
        Ok(Self {
            vertices,
            triangles,
        })
    }
}

struct Signal {
    dimension: usize,
    values: Vec<f32>,
}

impl Signal {
    unsafe fn copy(data: *const f32, rows: usize, dimension: usize, stride: usize) -> Hr<Self> {
        if data.is_null() || rows == 0 || dimension == 0 || stride < dimension {
            return Err(D3DERR_INVALIDCALL);
        }
        let end = (rows - 1)
            .checked_mul(stride)
            .and_then(|offset| offset.checked_add(dimension))
            .filter(|&n| n <= MAX_VALUES)
            .ok_or(E_OUTOFMEMORY)?;
        checked_range(data, end, false)?;
        let mut values = reserve(extent(rows, dimension)?)?;
        for i in 0..rows {
            for j in 0..dimension {
                values.push(data.add(i * stride + j).read_unaligned());
            }
        }
        finite(&values)?;
        Ok(Self { dimension, values })
    }

    fn row(&self, index: usize) -> &[f32] {
        let start = index * self.dimension;
        &self.values[start..start + self.dimension]
    }
}

#[derive(Clone, Copy)]
pub(super) struct Callback {
    pub(super) address: usize,
    pub(super) context: Object,
}

impl Callback {
    pub(super) fn check(self) -> Hr<()> {
        checked_range(self.address as *const u8, 1, false)?;
        if crate::is_unregistered_host_text(self.address) {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(())
    }

    pub(super) unsafe fn progress(self, i: usize, faces: usize) -> Hr<()> {
        if self.address == 0 {
            return Ok(());
        }
        self.check()?;
        let complete = i as f32 / faces as f32;
        // FLOAT in XMM0, user context in RDX. LPD3DXUVATLASCB
        // permits continuing only when the callback returns S_OK.
        let (result, _) = crate::call_guest8_xmm(
            self.address,
            0,
            self.context as u64,
            0,
            0,
            0,
            0,
            0,
            0,
            [complete.to_bits() as u128, 0, 0, 0],
        );
        if result as HRESULT == S_OK {
            Ok(())
        } else {
            Err(E_ABORT)
        }
    }

    unsafe fn sample(self, uv: Point, face: usize, output: &mut [f32]) -> Hr<()> {
        self.check()?;
        let point = uv.map(|v| v as f32);
        finite(&point)?;
        // Detect a callback returning success without initializing all
        // requested components. The callback receives exactly one row.
        output.fill(f32::NAN);
        let hr = crate::call_guest8(
            self.address,
            point.as_ptr() as u64,
            face as u64,
            output.len() as u64,
            self.context as u64,
            output.as_mut_ptr() as u64,
            0,
            0,
            0,
        ) as HRESULT;
        if hr != S_OK {
            return Err(if hr < 0 { hr } else { E_ABORT });
        }
        finite(output)
    }
}

// In the face's orthonormal frame, the first edge lies on +x. Vertex
// coordinates are (0,0), (width,0) and (offset,height).
struct Chart {
    width: f64,
    offset: f64,
    height: f64,
    area: f64,
}

impl Chart {
    fn new(vertices: [Vertex; 3]) -> Option<Self> {
        let [p, q, r] = vertices.map(|v| v.position);
        let a: [f64; 3] = std::array::from_fn(|i| q[i] - p[i]);
        let b: [f64; 3] = std::array::from_fn(|i| r[i] - p[i]);
        let dot = |x: [f64; 3], y: [f64; 3]| x[0] * y[0] + x[1] * y[1] + x[2] * y[2];
        let normal = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        let area = dot(normal, normal).sqrt() / 2.;
        if area <= ZERO {
            return None;
        }
        let width = dot(a, a).sqrt();
        Some(Self {
            width,
            offset: dot(a, b) / width,
            height: 2. * area / width,
            area,
        })
    }

    fn gradient(&self, values: [f64; 3]) -> Point {
        let [a, b, c] = values;
        let dx = (b - a) / self.width;
        [dx, (c - a - self.offset * dx) / self.height]
    }

    fn linear(&self, samples: [&[f32]; 3], total: &mut Tensor) {
        // UVAtlas's per-vertex routine uses signed triangle area in
        // the denominator, yielding twice each affine derivative.
        for channel in 0..samples[0].len() {
            let [dx, dy] = self.gradient(samples.map(|v| v[channel] as f64));
            accumulate(total, dx, dy, 4.);
        }
    }
}

fn accumulate(total: &mut Tensor, x: f64, y: f64, weight: f64) {
    total[0] += weight * x * x;
    total[1] += weight * x * y;
    total[2] += weight * y * y;
}

fn area([a, b, c]: [Point; 3]) -> f64 {
    ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() * 0.5
}

struct Procedure {
    dimension: usize,
    distance: f64,
    callback: Callback,
}

impl Procedure {
    unsafe fn integrate(
        &self,
        chart: &Chart,
        uv: [Point; 3],
        face: usize,
        flags: u32,
        budget: &mut usize,
    ) -> Hr<Tensor> {
        if area(uv) <= ZERO {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut longest = 0_f64;
        for i in 0..3 {
            let (a, b) = (uv[i], uv[(i + 1) % 3]);
            longest = longest.max((b[0] - a[0]).hypot(b[1] - a[1]));
        }
        // Uniform midpoint subdivision preserves the shape of every
        // subtriangle. The reference implementation limits depth to eight.
        let mut n = 1usize;
        while longest > self.distance * n as f64 {
            if n == 256 {
                // Do not return a result that violates the requested spacing.
                return Err(E_OUTOFMEMORY);
            }
            n *= 2;
        }
        let count = (n + 1) * (n + 2) / 2;
        let values = extent(count, self.dimension)?;
        *budget = budget.checked_sub(values).ok_or(E_OUTOFMEMORY)?;
        let mut samples = Signal {
            dimension: self.dimension,
            values: reserve(values)?,
        };
        samples.values.resize(values, 0.);
        let index = |x: usize, y: usize| y * (2 * n + 3 - y) / 2 + x;
        for y in 0..=n {
            for x in 0..=n - y {
                let point = std::array::from_fn(|k| {
                    let v =
                        (uv[0][k] * (n - x - y) as f64 + uv[1][k] * x as f64 + uv[2][k] * y as f64)
                            / n as f64;
                    if flags & (1 << k) != 0 {
                        v.rem_euclid(1.)
                    } else {
                        v
                    }
                });
                let first = index(x, y) * self.dimension;
                self.callback.sample(
                    point,
                    face,
                    &mut samples.values[first..first + self.dimension],
                )?;
            }
        }
        // Each subtriangle's gradient is n times its differences evaluated
        // on the original chart and its area fraction is 1/n^2. Those two
        // factors cancel in the area-weighted average of outer products.
        let mut tensor = [0.; 3];
        for y in 0..n {
            for x in 0..n - y {
                let a = samples.row(index(x, y));
                let b = samples.row(index(x + 1, y));
                let c = samples.row(index(x, y + 1));
                chart.linear([a, b, c], &mut tensor);
                if x + y + 1 < n {
                    let d = samples.row(index(x + 1, y + 1));
                    chart.linear([d, c, b], &mut tensor);
                }
            }
        }
        Ok(tensor)
    }
}

// Convex clipping by the four cell boundaries adds at most four vertices
// to an input triangle. Fixed scratch avoids allocating per texel.
struct Polygon {
    points: [Point; 7],
    len: usize,
}

impl Polygon {
    fn new(triangle: [Point; 3]) -> Self {
        let mut points = [[0.; 2]; 7];
        points[..3].copy_from_slice(&triangle);
        Self { points, len: 3 }
    }

    fn push(&mut self, point: Point) -> Hr<()> {
        *self.points.get_mut(self.len).ok_or(D3DERR_INVALIDCALL)? = point;
        self.len += 1;
        Ok(())
    }

    fn clip(&mut self, axis: usize, boundary: f64, greater: bool) -> Hr<()> {
        if self.len < 3 {
            return Ok(());
        }
        let mut clipped = Self {
            points: [[0.; 2]; 7],
            len: 0,
        };
        let mut a = self.points[self.len - 1];
        for &b in &self.points[..self.len] {
            let x = a[axis] - boundary;
            let y = b[axis] - boundary;
            if (x < 0. && y > 0.) || (x > 0. && y < 0.) {
                let mut hit = [0.; 2];
                let j = 1 - axis;
                hit[axis] = boundary;
                hit[j] = a[j] + (b[j] - a[j]) * (x / (x - y));
                clipped.push(hit)?;
            }
            if y == 0. || (y > 0.) == greater {
                clipped.push(b)?;
            }
            a = b;
        }
        *self = clipped;
        Ok(())
    }
}

struct Axis {
    first: i64,
    last: i64,
    count: i64,
    wrap: bool,
}

impl Axis {
    fn new(points: [f64; 3], size: usize, wrap: bool) -> Hr<Self> {
        let count = size as i64;
        let cell = |x: f64| {
            // In clamp mode the first and last texels extend outwards.
            // All out-of-range cells on either side have the same value.
            if wrap {
                if x.abs() > i32::MAX as f64 {
                    return Err(D3DERR_INVALIDCALL);
                }
                Ok(x.floor() as i64)
            } else {
                Ok((x.floor() as i64).clamp(-1, count - 1))
            }
        };
        let [a, b, c] = points;
        Ok(Self {
            first: cell(a.min(b).min(c))?,
            last: cell(a.max(b).max(c))?,
            count,
            wrap,
        })
    }

    fn len(&self) -> usize {
        (self.last - self.first + 1) as usize
    }

    fn intersect(&self, poly: &mut Polygon, axis: usize, i: i64) -> Hr<[usize; 2]> {
        if self.wrap || i >= 0 {
            poly.clip(axis, i as f64, true)?;
        }
        if self.wrap || i < self.count - 1 {
            poly.clip(axis, (i + 1) as f64, false)?;
        }
        Ok([i, i + 1].map(|p| {
            if self.wrap {
                p.rem_euclid(self.count) as usize
            } else {
                p.clamp(0, self.count - 1) as usize
            }
        }))
    }
}

pub(super) struct Grid {
    pub(super) width: usize,
    pub(super) height: usize,
    signal: Signal,
}

impl Grid {
    pub(super) fn red(&self, x: usize, y: usize) -> f32 {
        self.signal.row(y * self.width + x)[0]
    }

    pub(super) unsafe fn texture(texture: Object) -> Hr<Self> {
        if filter::kind(texture)? != Kind::Texture {
            return Err(D3DERR_INVALIDCALL);
        }
        let (size, format) = filter::describe_level(texture, Kind::Texture, 0)?;
        let pixels = {
            let level = filter::level(texture, Kind::Texture, 0, 0)?;
            read_surface_checked(level.object(), null(), |f| {
                // IMTFromTexture takes no palette. Its colors must be
                // recoverable directly from the supplied texture.
                if f.rgb == Channel::Index || f.code != format {
                    Err(D3DERR_INVALIDCALL)
                } else {
                    Ok(())
                }
            })?
        };
        let (width, height) = (pixels.rect.width, pixels.rect.height);
        if [width as u32, height as u32, 1] != size || width == 0 || height == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let transfer = Transfer::new(
            &pixels,
            Layout::get(D3DFMT_A32B32G32R32F)?.format,
            [[0; 4]; 256],
            NONE,
            0,
        )?;
        let mut values = reserve(extent(extent(width, height)?, 4)?)?;
        for y in 0..height {
            for x in 0..width {
                let rgba = transfer.sample(x, y);
                finite(&rgba)?;
                values.extend_from_slice(&rgba);
            }
        }
        Ok(Self {
            width,
            height,
            signal: Signal {
                dimension: 4,
                values,
            },
        })
    }

    fn integrate(
        &self,
        chart: &Chart,
        uv: [Point; 3],
        flags: u32,
        budget: &mut usize,
    ) -> Hr<Tensor> {
        if area(uv) <= ZERO {
            return Ok([0.; 3]);
        }
        // Bilinear interpolation is piecewise polynomial in texel space.
        // The UVAtlas convention places sample i at coordinate i/width.
        let texel = uv.map(|[u, v]| [u * self.width as f64, v * self.height as f64]);
        let x = texel.map(|t| t[0]);
        let y = texel.map(|t| t[1]);
        let horizontal = Axis::new(x, self.width, flags & WRAP_U != 0)?;
        let vertical = Axis::new(y, self.height, flags & WRAP_V != 0)?;
        let cells = extent(horizontal.len(), vertical.len())?;
        *budget = budget
            .checked_sub(extent(cells, self.signal.dimension)?)
            .ok_or(E_OUTOFMEMORY)?;
        let [xx, xy] = chart.gradient(x);
        let [yx, yy] = chart.gradient(y);
        let normalization = self.width as f64 * self.height as f64 * chart.area;
        let sample = |i: usize, j: usize| self.signal.row(j * self.width + i);
        let mut total = [0.; 3];
        for j in vertical.first..=vertical.last {
            let mut strip = Polygon::new(texel);
            let [y0, y1] = vertical.intersect(&mut strip, 1, j)?;
            if strip.len < 3 {
                continue;
            }
            for i in horizontal.first..=horizontal.last {
                let mut poly = Polygon {
                    points: strip.points,
                    len: strip.len,
                };
                let [x0, x1] = horizontal.intersect(&mut poly, 0, i)?;
                if poly.len < 3 {
                    continue;
                }
                let corners = [
                    sample(x0, y0),
                    sample(x1, y0),
                    sample(x0, y1),
                    sample(x1, y1),
                ];
                for k in 2..poly.len {
                    let triangle = [poly.points[0], poly.points[k - 1], poly.points[k]];
                    let weight = area(triangle) / (3. * normalization);
                    if weight == 0. {
                        continue;
                    }
                    // A bilinear signal has affine derivatives. Their outer
                    // products are quadratic, integrated exactly by the
                    // three equal-weight edge midpoints of each triangle.
                    for edge in 0..3 {
                        let a = triangle[edge];
                        let b = triangle[(edge + 1) % 3];
                        let u = (a[0] + b[0]) * 0.5 - i as f64;
                        let v = (a[1] + b[1]) * 0.5 - j as f64;
                        for channel in 0..self.signal.dimension {
                            let [q00, q10, q01, q11] = corners.map(|q| q[channel] as f64);
                            let mixed = (q11 - q01) - (q10 - q00);
                            let du = q10 - q00 + mixed * v;
                            let dv = q01 - q00 + mixed * u;
                            accumulate(&mut total, du * xx + dv * yx, du * xy + dv * yy, weight);
                        }
                    }
                }
            }
        }
        Ok(total)
    }
}

enum Source {
    Vertex(Signal),
    Texel(Grid),
    Callback(Procedure),
}

unsafe fn compute(
    mesh: Object,
    uv_index: Option<u32>,
    flags: u32,
    status: Callback,
    out: *mut Object,
    signal: impl FnOnce(usize) -> Hr<Source>,
) -> HRESULT {
    let result = (|| {
        checked_range(out, 1, true)?;
        out.write_unaligned(null_mut());
        if flags & !(WRAP_U | WRAP_V) != 0 || uv_index.is_some_and(|i| i > 15) {
            return Err(D3DERR_INVALIDCALL);
        }
        if status.address != 0 {
            status.check()?;
        }
        let geometry = Geometry::read(mesh, uv_index)?;
        let source = signal(geometry.vertices.len())?;
        let faces = geometry.triangles.len();
        let mut bytes = reserve(faces * size_of::<[f32; 3]>())?;
        let mut budget = MAX_VALUES;
        for (i, &indices) in geometry.triangles.iter().enumerate() {
            if i % 64 == 0 {
                status.progress(i, faces)?;
            }
            let triangle = indices.map(|v| geometry.vertices[v as usize]);
            let uv = triangle.map(|v| v.uv);
            let tensor = if let Some(chart) = Chart::new(triangle) {
                match &source {
                    Source::Vertex(samples) => {
                        budget = budget.checked_sub(samples.dimension).ok_or(E_OUTOFMEMORY)?;
                        let mut sum = [0.; 3];
                        chart.linear(indices.map(|v| samples.row(v as usize)), &mut sum);
                        sum
                    }
                    Source::Texel(grid) => grid.integrate(&chart, uv, flags, &mut budget)?,
                    Source::Callback(proc) => proc.integrate(&chart, uv, i, flags, &mut budget)?,
                }
            } else {
                [0.; 3]
            };
            let values = tensor.map(|v| if v.abs() <= ZERO { 0. } else { v as f32 });
            finite(&values)?;
            for v in values {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        status.progress(faces, faces)?;
        checked_range(out, 1, true)?;
        out.write_unaligned(blob::new(bytes));
        Ok(())
    })();
    result.err().unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DXComputeIMTFromPerVertexSignal(
    mesh: Object,
    signal: *const f32,
    dimension: u32,
    stride: u32,
    flags: u32,
    status: usize,
    context: Object,
    out: *mut Object,
) -> HRESULT {
    compute(
        mesh,
        None,
        flags,
        Callback {
            address: status,
            context,
        },
        out,
        |count| {
            if stride % 4 != 0 {
                return Err(D3DERR_INVALIDCALL);
            }
            Ok(Source::Vertex(Signal::copy(
                signal,
                count,
                dimension as usize,
                stride as usize / 4,
            )?))
        },
    )
}

pub unsafe extern "win64" fn D3DXComputeIMTFromPerTexelSignal(
    mesh: Object,
    texture_index: u32,
    signal: *const f32,
    width: u32,
    height: u32,
    dimension: u32,
    components: u32,
    flags: u32,
    status: usize,
    context: Object,
    out: *mut Object,
) -> HRESULT {
    compute(
        mesh,
        Some(texture_index),
        flags,
        Callback {
            address: status,
            context,
        },
        out,
        |_| {
            let (width, height) = (width as usize, height as usize);
            let values = Signal::copy(
                signal,
                extent(width, height)?,
                dimension as usize,
                components as usize,
            )?;
            Ok(Source::Texel(Grid {
                width,
                height,
                signal: values,
            }))
        },
    )
}

pub unsafe extern "win64" fn D3DXComputeIMTFromTexture(
    mesh: Object,
    texture: Object,
    texture_index: u32,
    flags: u32,
    status: usize,
    context: Object,
    out: *mut Object,
) -> HRESULT {
    compute(
        mesh,
        Some(texture_index),
        flags,
        Callback {
            address: status,
            context,
        },
        out,
        |_| Ok(Source::Texel(Grid::texture(texture)?)),
    )
}

pub(super) unsafe extern "win64" fn compute_imt_from_signal(
    mesh: Object,
    texture_index: u32,
    dimension: u32,
    distance: f32,
    flags: u32,
    callback: usize,
    user: Object,
    status: usize,
    context: Object,
    out: *mut Object,
) -> HRESULT {
    compute(
        mesh,
        Some(texture_index),
        flags,
        Callback {
            address: status,
            context,
        },
        out,
        |_| {
            let callback = Callback {
                address: callback,
                context: user,
            };
            callback.check()?;
            if dimension == 0 || !distance.is_finite() || distance <= 0. {
                return Err(D3DERR_INVALIDCALL);
            }
            Ok(Source::Callback(Procedure {
                dimension: dimension as usize,
                distance: distance as f64,
                callback,
            }))
        },
    )
}

crate::win64_bridge!(fn compute_imt_from_signal(Object,u32,u32,f32,u32,usize,Object,usize,Object,*mut Object) -> HRESULT);

#[cfg(test)]
mod tests {
    use super::super::mesh::END;
    use super::super::mesh_object::{tests::TestDevice, D3DXCreateMesh, Interface};
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw, register_vtable, register_vtable_once};
    use crate::misc::d3d9::{D3DLOCKED_RECT, D3DRTYPE_TEXTURE, D3DSURFACE_DESC};
    use crate::types::E_FAIL;
    use std::ptr::addr_of_mut;
    use std::sync::OnceLock;

    #[test]
    fn registry_versions_and_types() {
        for version in 26..=43 {
            let dll = format!("d3dx9_{version}.dll");
            for (name, entry) in [
                (
                    "D3DXComputeIMTFromPerVertexSignal",
                    D3DXComputeIMTFromPerVertexSignal as *const (),
                ),
                (
                    "D3DXComputeIMTFromPerTexelSignal",
                    D3DXComputeIMTFromPerTexelSignal as *const (),
                ),
                (
                    "D3DXComputeIMTFromTexture",
                    D3DXComputeIMTFromTexture as *const (),
                ),
                (
                    "D3DXComputeIMTFromSignal",
                    crate::bridge_entry!(compute_imt_from_signal),
                ),
            ] {
                assert_eq!(crate::lookup(&dll, name), Some(entry), "{dll}!{name}");
            }
        }
        unsafe {
            type FromTexel = unsafe extern "win64" fn(
                Object,
                u32,
                *const f32,
                u32,
                u32,
                u32,
                u32,
                u32,
                usize,
                Object,
                *mut Object,
            ) -> HRESULT;
            let f: FromTexel = std::mem::transmute(
                crate::lookup("d3dx9_43", "D3DXComputeIMTFromPerTexelSignal").unwrap(),
            );
            assert_eq!(
                f(
                    null_mut(),
                    0,
                    null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut()
                ),
                D3DERR_INVALIDCALL
            );
        }
    }

    fn triangle(scale: [f32; 2], uv: [f32; 2], faces: u32, wide: bool, f: impl FnOnce(Object)) {
        unsafe {
            let mut device = TestDevice::new();
            let decl = [
                Element {
                    stream: 0,
                    offset: 0,
                    elem_type: 2,
                    method: 0,
                    usage: 0,
                    usage_index: 0,
                },
                Element {
                    stream: 0,
                    offset: 12,
                    elem_type: 1,
                    method: 0,
                    usage: 5,
                    usage_index: 2,
                },
                END,
            ];
            let mut ptr = null_mut();
            assert_eq!(
                D3DXCreateMesh(
                    faces,
                    3,
                    0x220 | u32::from(wide),
                    decl.as_ptr(),
                    device.ptr(),
                    &mut ptr
                ),
                S_OK
            );
            let obj = Interface::adopt(ptr).unwrap();
            let mesh = Mesh(obj.ptr());
            // A translated triangle in the YZ plane catches assumptions
            // that canonical coordinates are raw mesh X and Y values.
            let vertices = [
                [3., -2., 5., 0., 0.],
                [3., -2. + scale[0], 5., uv[0], 0.],
                [3., -2., 5. + scale[1], 0., uv[1]],
            ];
            mesh.with_buffer(BASE_LOCK_VERTEX, 0, |data| {
                data.cast::<[[f32; 5]; 3]>().write_unaligned(vertices);
                Ok(())
            })
            .unwrap();
            mesh.with_buffer(BASE_LOCK_INDEX, 0, |data| {
                for i in 0..faces as usize {
                    if wide {
                        data.cast::<[u32; 3]>().add(i).write_unaligned([0, 1, 2]);
                    } else {
                        data.cast::<[u16; 3]>().add(i).write_unaligned([0, 1, 2]);
                    }
                }
                Ok(())
            })
            .unwrap();
            f(ptr);
            drop(obj);
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    unsafe fn read(buffer: Object, count: usize) -> Vec<[f32; 3]> {
        assert!(!buffer.is_null());
        assert_eq!(com_call_slot_raw(buffer, 4, &[]), Some((count * 12) as u64));
        let data = com_call_slot_raw(buffer, 3, &[]).unwrap() as *const [f32; 3];
        let result = (0..count).map(|i| data.add(i).read_unaligned()).collect();
        assert_eq!(com_call_release(buffer), 0);
        result
    }

    fn near(actual: [f32; 3], expected: [f32; 3]) {
        for (a, b) in actual.into_iter().zip(expected) {
            assert!((a - b).abs() < 1e-5, "{actual:?} != {expected:?}");
        }
    }

    #[derive(Default)]
    struct Progress {
        values: Vec<f32>,
        stop: usize,
        change: *mut f32,
    }

    unsafe extern "win64" fn progress(done: f32, context: *mut Progress) -> HRESULT {
        if context.is_null() {
            return E_FAIL;
        }
        let state = &mut *context;
        state.values.push(done);
        if !state.change.is_null() {
            state.change.write_unaligned(999.);
        }
        if state.stop == state.values.len() {
            1
        } else {
            S_OK
        }
    }
    crate::win64_bridge!(fn progress(f32,*mut Progress)->HRESULT);

    #[derive(Default)]
    struct Samples {
        count: [usize; 2],
        midpoints: usize,
        stop: bool,
        incomplete: bool,
    }

    unsafe extern "win64" fn sample(
        uv: *const [f32; 2],
        face: u32,
        n: u32,
        context: *mut Samples,
        out: *mut f32,
    ) -> HRESULT {
        if context.is_null() || uv.is_null() || out.is_null() || face >= 2 || n != 2 {
            return E_FAIL;
        }
        let s = &mut *context;
        let [u, v] = uv.read_unaligned();
        s.count[face as usize] += 1;
        if u == 0.5 && v == 0.25 {
            s.midpoints += 1;
        }
        if s.stop {
            return E_FAIL;
        }
        out.write_unaligned(2. * u - 3. * v + face as f32);
        if !s.incomplete {
            out.add(1).write_unaligned(u + 3. * v);
        }
        S_OK
    }

    fn callbacks() -> [usize; 2] {
        register_vtable([
            crate::bridge_entry!(progress) as usize,
            sample as *const () as usize,
        ])
    }

    #[test]
    fn per_vertex_unaligned_strides_and_cancelled_progress() {
        triangle([2., 3.], [1., 1.], 65, false, |mesh| unsafe {
            let [status, _] = callbacks();
            let mut src = [0x55u8; 39];
            let values = src.as_mut_ptr().add(1).cast::<f32>();
            for (i, v) in [0., 0., f32::NAN, 2., 1., f32::NAN, -3., 3., f32::NAN]
                .into_iter()
                .enumerate()
            {
                values.add(i).write_unaligned(v);
            }
            let mut state = Progress {
                change: values,
                ..Default::default()
            };
            let mut output = [0xddu8; 10];
            let out = output.as_mut_ptr().add(1).cast::<Object>();
            let call = |state: &mut Progress| {
                D3DXComputeIMTFromPerVertexSignal(
                    mesh,
                    values,
                    2,
                    12,
                    0,
                    status,
                    (state as *mut Progress).cast(),
                    out,
                )
            };
            assert_eq!(call(&mut state), S_OK);
            assert_eq!(state.values, [0., 64. / 65., 1.]);
            assert_eq!(values.read_unaligned(), 999.);
            for tensor in read(out.read_unaligned(), 65) {
                near(tensor, [5., -2., 8.]);
            }
            assert_eq!([output[0], output[9]], [0xdd; 2]);
            for stop in [1, 2, 3] {
                state = Progress {
                    stop,
                    ..Default::default()
                };
                assert_eq!(call(&mut state), E_ABORT);
                assert!(out.read_unaligned().is_null());
                assert_eq!(state.values.len(), stop);
            }
        });
    }

    #[test]
    fn signal_subdivision_indices_xmm_and_failing_callbacks() {
        triangle([2., 3.], [1., 1.], 2, true, |mesh| unsafe {
            let [status, signal] = callbacks();
            let mut p = Progress::default();
            let mut s = Samples::default();
            let mut output = null_mut();
            let user = addr_of_mut!(s).cast::<c_void>();
            let context = addr_of_mut!(p).cast::<c_void>();
            #[cfg(target_arch = "aarch64")]
            let result = compute_imt_from_signal::bridge(
                mesh as u64,
                2,
                2,
                0,
                0,
                signal as u64,
                user as u64,
                status as u64,
                context as u64,
                addr_of_mut!(output) as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                8.,
                9.,
                10.,
                f64::from_bits(0xfedc_ba98_0000_0000 | 0.6f32.to_bits() as u64),
            );
            #[cfg(not(target_arch = "aarch64"))]
            let result = compute_imt_from_signal(
                mesh,
                2,
                2,
                0.6,
                0,
                signal,
                user,
                status,
                context,
                &mut output,
            );
            assert_eq!(result, S_OK);
            assert_eq!(p.values, [0., 1.]);
            assert_eq!(s.count, [15, 15]);
            assert_eq!(s.midpoints, 2);
            for tensor in read(output, 2) {
                near(tensor, [5., -2., 8.]);
            }
            s.stop = true;
            assert_eq!(
                compute_imt_from_signal(
                    mesh,
                    2,
                    2,
                    1.,
                    0,
                    signal,
                    addr_of_mut!(s).cast(),
                    0,
                    null_mut(),
                    &mut output
                ),
                E_FAIL
            );
            assert!(output.is_null());
            s.stop = false;
            s.incomplete = true;
            assert_eq!(
                compute_imt_from_signal(
                    mesh,
                    2,
                    2,
                    2.,
                    0,
                    signal,
                    addr_of_mut!(s).cast(),
                    0,
                    null_mut(),
                    &mut output
                ),
                D3DERR_INVALIDCALL
            );
            assert!(output.is_null());
            for distance in [0., -1., f32::NAN, f32::INFINITY] {
                assert_eq!(
                    compute_imt_from_signal(
                        mesh,
                        2,
                        2,
                        distance,
                        0,
                        signal,
                        addr_of_mut!(s).cast(),
                        0,
                        null_mut(),
                        &mut output
                    ),
                    D3DERR_INVALIDCALL
                );
            }
            assert_eq!(
                compute_imt_from_signal(
                    mesh,
                    2,
                    2,
                    0.0001,
                    0,
                    signal,
                    addr_of_mut!(s).cast(),
                    0,
                    null_mut(),
                    &mut output
                ),
                E_OUTOFMEMORY
            );
        });
    }

    #[test]
    fn texel_bilinear_gradient_integrates_cross_term_and_ignores_extra_components() {
        triangle([1., 1.], [0.5, 0.5], 1, false, |mesh| unsafe {
            // Over the unit geometry triangle the two varying components
            // are x+2y and xy. E[x^2]=E[y^2]=1/6 and E[xy]=1/12.
            let mut input = Vec::new();
            for i in 0..4 {
                input.extend([i as f32, 20., 30., 40., f32::from(i == 3), f32::NAN]);
            }
            let mut out = null_mut();
            let mut p = Progress::default();
            assert_eq!(
                D3DXComputeIMTFromPerTexelSignal(
                    mesh,
                    2,
                    input.as_ptr(),
                    2,
                    2,
                    5,
                    6,
                    0,
                    callbacks()[0],
                    addr_of_mut!(p).cast(),
                    &mut out
                ),
                S_OK
            );
            assert_eq!(p.values, [0., 1.]);
            near(
                read(out, 1)[0],
                [
                    (1. + 1. / 6.) / 4.,
                    (2. + 1. / 12.) / 4.,
                    (4. + 1. / 6.) / 4.,
                ],
            );
        });
    }

    #[test]
    fn texel_cell_boundaries_clamping_and_wrapping() {
        for sign in [-1., 1.] {
            triangle([1., 1.], [sign, sign], 1, true, |mesh| unsafe {
                let values = [0., 1.];
                for (width, height, flag) in [(2, 1, WRAP_U), (1, 2, WRAP_V)] {
                    for flags in [0, flag, WRAP_U | WRAP_V] {
                        let mut out = null_mut();
                        assert_eq!(
                            D3DXComputeIMTFromPerTexelSignal(
                                mesh,
                                2,
                                values.as_ptr(),
                                width,
                                height,
                                1,
                                1,
                                flags,
                                0,
                                null_mut(),
                                &mut out
                            ),
                            S_OK
                        );
                        let mut tensor = [0.; 3];
                        tensor[if width == 2 { 0 } else { 2 }] = if flags & flag != 0 {
                            4.
                        } else if sign < 0. {
                            0.
                        } else {
                            3.
                        };
                        near(read(out, 1)[0], tensor);
                    }
                }
            });
        }
    }

    #[test]
    fn invalid_layout_signal_and_callback_failures_do_not_publish() {
        triangle([1., 1.], [1., 1.], 1, false, |mesh| unsafe {
            let values = [0., 1., 2.];
            let mut out = 1usize as Object;
            let ptr = values.as_ptr();
            for (dim, stride, flags, status) in [
                (0, 4, 0, 0),
                (2, 4, 0, 0),
                (1, 6, 0, 0),
                (1, 4, 4, 0),
                (1, 4, 0, 1),
            ] {
                assert_eq!(
                    D3DXComputeIMTFromPerVertexSignal(
                        mesh,
                        ptr,
                        dim,
                        stride,
                        flags,
                        status,
                        null_mut(),
                        &mut out
                    ),
                    D3DERR_INVALIDCALL
                );
                assert!(out.is_null());
            }
            assert_eq!(
                D3DXComputeIMTFromPerVertexSignal(mesh, ptr, 1, 4, 0, 0, null_mut(), null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXComputeIMTFromPerVertexSignal(
                    mesh,
                    [1., 2., f32::NAN].as_ptr(),
                    1,
                    4,
                    0,
                    0,
                    null_mut(),
                    &mut out
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXComputeIMTFromPerTexelSignal(
                    mesh,
                    0,
                    ptr,
                    1,
                    1,
                    1,
                    1,
                    0,
                    0,
                    null_mut(),
                    &mut out
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXComputeIMTFromPerTexelSignal(
                    mesh,
                    2,
                    ptr,
                    1,
                    1,
                    2,
                    1,
                    0,
                    0,
                    null_mut(),
                    &mut out
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXComputeIMTFromPerTexelSignal(
                    mesh,
                    2,
                    ptr,
                    u32::MAX,
                    u32::MAX,
                    1,
                    1,
                    0,
                    0,
                    null_mut(),
                    &mut out
                ),
                E_OUTOFMEMORY
            );
            assert_eq!(
                compute_imt_from_signal(mesh, 2, 1, 1., 0, 0, null_mut(), 0, null_mut(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXComputeIMTFromTexture(mesh, null_mut(), 2, 0, 0, null_mut(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
        });
        triangle([0., 1.], [1., 1.], 1, false, |mesh| unsafe {
            let mut out = null_mut();
            assert_eq!(
                D3DXComputeIMTFromPerVertexSignal(
                    mesh,
                    [1., 2., 3.].as_ptr(),
                    1,
                    4,
                    0,
                    0,
                    null_mut(),
                    &mut out
                ),
                S_OK
            );
            assert_eq!(read(out, 1)[0], [0.; 3]);
        });
    }

    #[repr(C)]
    struct TestSurface {
        table: *const usize,
        desc: D3DSURFACE_DESC,
        refs: u32,
        locks: u32,
        unlocks: u32,
        fail: bool,
        bytes: [u8; 22],
    }
    #[repr(C)]
    struct TestTexture {
        table: *const usize,
        surface: TestSurface,
    }

    unsafe extern "win64" fn kind(_: Object) -> u32 {
        D3DRTYPE_TEXTURE
    }
    unsafe extern "win64" fn level_desc(
        texture: *mut TestTexture,
        index: u32,
        out: *mut D3DSURFACE_DESC,
    ) -> HRESULT {
        if index != 0 {
            return E_FAIL;
        }
        out.write_unaligned((*texture).surface.desc);
        S_OK
    }
    unsafe extern "win64" fn level(
        texture: *mut TestTexture,
        index: u32,
        out: *mut *mut TestSurface,
    ) -> HRESULT {
        if index != 0 {
            return E_FAIL;
        }
        (*texture).surface.refs += 1;
        out.write_unaligned(addr_of_mut!((*texture).surface));
        S_OK
    }
    unsafe extern "win64" fn release(surface: *mut TestSurface) -> u32 {
        (*surface).refs -= 1;
        (*surface).refs
    }
    unsafe extern "win64" fn describe(
        surface: *mut TestSurface,
        out: *mut D3DSURFACE_DESC,
    ) -> HRESULT {
        out.write_unaligned((*surface).desc);
        S_OK
    }
    unsafe extern "win64" fn lock(
        surface: *mut TestSurface,
        out: *mut D3DLOCKED_RECT,
        rect: Object,
        flags: u32,
    ) -> HRESULT {
        if !rect.is_null() || flags != READONLY || (*surface).locks != (*surface).unlocks {
            return E_FAIL;
        }
        (*surface).locks += 1;
        out.write_unaligned(D3DLOCKED_RECT {
            bits: addr_of_mut!((*surface).bytes).cast::<u8>().add(1).cast(),
            pitch: 11,
        });
        S_OK
    }
    unsafe extern "win64" fn unlock(surface: *mut TestSurface) -> HRESULT {
        (*surface).unlocks += 1;
        if (*surface).fail {
            E_FAIL
        } else {
            S_OK
        }
    }

    #[test]
    fn texture_gradient_uses_normalized_channels_and_releases_read_lock() {
        triangle([1., 1.], [1., 1.], 1, false, |mesh| unsafe {
            static TEXTURE: OnceLock<[usize; 19]> = OnceLock::new();
            static SURFACE: OnceLock<[usize; 15]> = OnceLock::new();
            let mut texture = TestTexture {
                table: register_vtable_once(&TEXTURE, || {
                    let mut slots = [0; 19];
                    slots[10] = kind as *const () as usize;
                    slots[17] = level_desc as *const () as usize;
                    slots[18] = level as *const () as usize;
                    slots
                }),
                surface: TestSurface {
                    table: register_vtable_once(&SURFACE, || {
                        let mut slots = [0; 15];
                        slots[2] = release as *const () as usize;
                        slots[12] = describe as *const () as usize;
                        slots[13] = lock as *const () as usize;
                        slots[14] = unlock as *const () as usize;
                        slots
                    }),
                    desc: D3DSURFACE_DESC {
                        width: 2,
                        height: 2,
                        format: 21,
                        res_type: 1,
                        ..Default::default()
                    },
                    refs: 0,
                    locks: 0,
                    unlocks: 0,
                    fail: false,
                    bytes: [
                        0x55, 0, 0, 0, 255, 0, 0, 255, 255, 0xcd, 0xcd, 0xcd, 0, 255, 0, 255, 0,
                        255, 255, 255, 0xdd, 0xdd,
                    ],
                },
            };
            let original = texture.surface.bytes;
            let mut out = null_mut();
            assert_eq!(
                D3DXComputeIMTFromTexture(
                    mesh,
                    addr_of_mut!(texture).cast(),
                    2,
                    0,
                    0,
                    null_mut(),
                    &mut out
                ),
                S_OK
            );
            near(read(out, 1)[0], [3., 0., 3.]);
            assert_eq!(
                D3DXComputeIMTFromTexture(
                    mesh,
                    addr_of_mut!(texture).cast(),
                    2,
                    WRAP_U | WRAP_V,
                    0,
                    null_mut(),
                    &mut out
                ),
                S_OK
            );
            near(read(out, 1)[0], [4., 0., 4.]);
            texture.surface.fail = true;
            assert_eq!(
                D3DXComputeIMTFromTexture(
                    mesh,
                    addr_of_mut!(texture).cast(),
                    2,
                    0,
                    0,
                    null_mut(),
                    &mut out
                ),
                E_FAIL
            );
            assert!(out.is_null());
            texture.surface.desc.format = 41;
            assert_eq!(
                D3DXComputeIMTFromTexture(
                    mesh,
                    addr_of_mut!(texture).cast(),
                    2,
                    0,
                    0,
                    null_mut(),
                    &mut out
                ),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
            let surface = texture.surface;
            assert_eq!((surface.refs, surface.locks, surface.unlocks), (0, 3, 3));
            assert_eq!(surface.bytes, original);
        });
    }
}
