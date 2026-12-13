// SPDX-License-Identifier: LGPL-2.1-or-later
// ABI from Wine 12.0-rc2 include/d3dx9mesh.h. Copyright (C) 2009 David
// Adam, 2010 Tony Wasserka. See LICENSE-LGPL-2.1.
//! Packs pre-parameterized UV charts into a 2D atlas. Geometry and chart
//! membership come from the caller. Layout uses a deterministic decreasing-
//! height shelf algorithm, with an optional quarter-turn per chart.
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxuvatlaspack>
//! <https://github.com/microsoft/UVAtlas/wiki/UVAtlasPack>

mod parameterize;
mod partition;
pub(super) use partition::{create_atlas, partition_atlas};

use super::imt::Callback;
use super::mesh::{Layout, TYPE_SIZE};
use super::mesh_cpu::{
    read_index_buffer, representative, reserve, validate_topology, Mesh, BASE_LOCK_INDEX,
    BASE_LOCK_VERTEX,
};
use super::mesh_object::{pack as pack_field, unpack, MAX_BUFFER};
use super::mesh_parts::Geometry;
use super::{checked_method, checked_range, D3DERR_INVALIDCALL, D3DVERTEXELEMENT9 as Element};
use crate::types::{E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::size_of;

type Object = *mut c_void;
type Point = [f64; 2];
type Face = [u32; 3];
type Hr<T = ()> = Result<T, HRESULT>;
const NONE: u32 = u32::MAX;
const TURNS: usize = 4;
const STEPS: usize = 32;
const TOTAL: usize = TURNS * STEPS + 2;

struct Progress {
    cb: Callback,
    frequency: f32,
    last: f32,
}

impl Progress {
    unsafe fn update(&mut self, step: usize) -> Hr<()> {
        let fraction = step as f32 / TOTAL as f32;
        if step == 0 || step == TOTAL || fraction - self.last >= self.frequency {
            self.cb.progress(step, TOTAL)?;
            self.last = fraction;
        }
        Ok(())
    }
}

fn one(layout: &Layout, usage: u8, index: u8) -> Hr<Element> {
    let mut iter = layout
        .attributes()
        .iter()
        .filter(|e| e.usage == usage && e.usage_index == index);
    let first = *iter.next().ok_or(D3DERR_INVALIDCALL)?;
    if first.method != 0 || iter.next().is_some() {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(first)
}

fn components(record: &[u8], element: Element) -> Hr<[f32; 4]> {
    let start = element.offset as usize;
    let end = start + TYPE_SIZE[element.elem_type as usize] as usize;
    unpack(element.elem_type, &record[start..end])
}

fn area([a, b, c]: [Point; 3]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

unsafe fn partition_ids(buffer: Object, faces: usize) -> Hr<Option<Vec<u32>>> {
    // Adjacency alone defines the cuts. When supplied, the final chart
    // IDs are read as one DWORD per face from the caller's ID3DXBuffer.
    if buffer.is_null() {
        return Ok(None);
    }
    let len = Mesh(buffer).get(4)? as usize;
    if len < faces * size_of::<u32>() {
        return Err(D3DERR_INVALIDCALL);
    }
    let get = checked_method(buffer, 3)?;
    let p = crate::call_guest8(get, buffer as u64, 0, 0, 0, 0, 0, 0, 0) as *const u32;
    checked_range(p, faces, false)?;
    let mut ids = reserve(faces)?;
    for i in 0..faces {
        ids.push(p.add(i).read_unaligned());
    }
    Ok(Some(ids))
}

fn groups(adjacency: &[Face], partition: Option<Vec<u32>>) -> Hr<(Vec<u32>, usize)> {
    // Edges may also be cut within a chart. All surviving edges must
    // join faces in the same chart. IDs need not be dense or ordered.
    let nf = adjacency.len();
    let mut parents = reserve(nf)?;
    parents.extend(0..nf as u32);
    for (face, edges) in adjacency.iter().enumerate() {
        for &n in edges {
            if n == NONE || n as usize <= face {
                continue;
            }
            if partition
                .as_ref()
                .is_some_and(|labels| labels[face] != labels[n as usize])
            {
                return Err(D3DERR_INVALIDCALL);
            }
            let a = representative(&mut parents, face);
            let b = representative(&mut parents, n as usize);
            parents[a.max(b)] = a.min(b) as u32;
        }
    }
    for i in 0..nf {
        parents[i] = representative(&mut parents, i) as u32;
    }
    let mut labels = reserve(nf)?;
    labels.extend_from_slice(partition.as_deref().unwrap_or(&parents));
    let mut order = reserve(nf)?;
    order.extend(0..nf);
    order.sort_unstable_by_key(|&i| (labels[i], i));
    let mut count = 0usize;
    let mut previous = None;
    let mut root = NONE;
    for i in order {
        if previous != Some(labels[i]) {
            count += 1;
            previous = Some(labels[i]);
            root = parents[i];
        } else if parents[i] != root {
            // A single chart cannot consist of disconnected pieces.
            return Err(D3DERR_INVALIDCALL);
        }
        labels[i] = count as u32 - 1;
    }
    Ok((labels, count))
}

// Preserve the caller's chart shape. A non-folded partition has matching
// coordinates on every joined edge and a simple, non-crossing boundary.
// Test segments ordered by chart and lower x coordinate.
fn validate_edges(mesh: &Geometry, adjacency: &[Face], labels: &[u32], uv: &[Point]) -> Hr<()> {
    let mut boundary = reserve(mesh.faces.len() * 3)?;
    for (i, &face) in mesh.faces.iter().enumerate() {
        for edge in 0..3 {
            let (a, b) = (face[edge], face[(edge + 1) % 3]);
            let n = adjacency[i][edge];
            if n == NONE {
                boundary.push([labels[i], a, b]);
            } else if (n as usize) > i {
                let j = n as usize;
                let reverse = adjacency[j]
                    .iter()
                    .position(|&v| v as usize == i)
                    .ok_or(D3DERR_INVALIDCALL)?;
                let right = mesh.faces[j];
                if uv[a as usize] != uv[right[(reverse + 1) % 3] as usize]
                    || uv[b as usize] != uv[right[reverse] as usize]
                {
                    return Err(D3DERR_INVALIDCALL);
                }
            }
        }
    }
    let low = |e: &[u32; 3]| uv[e[1] as usize][0].min(uv[e[2] as usize][0]);
    boundary.sort_unstable_by(|a, b| a[0].cmp(&b[0]).then_with(|| low(a).total_cmp(&low(b))));
    let mut budget = 64usize * 1024 * 1024;
    for (i, &[chart, a, b]) in boundary.iter().enumerate() {
        let (p, q) = (uv[a as usize], uv[b as usize]);
        for edge in &boundary[i + 1..] {
            if chart != edge[0] || low(edge) > p[0].max(q[0]) {
                break;
            }
            budget = budget.checked_sub(1).ok_or(E_OUTOFMEMORY)?;
            let [_, c, d] = *edge;
            let (r, s) = (uv[c as usize], uv[d as usize]);
            if p[1].min(q[1]) > r[1].max(s[1]) || p[1].max(q[1]) < r[1].min(s[1]) {
                continue;
            }
            if a == c || a == d || b == c || b == d {
                let joint = if a == c || a == d { a } else { b };
                let u = uv[joint as usize];
                let v = if joint == a { q } else { p };
                let w = if joint == c { s } else { r };
                if area([u, v, w]) != 0.
                    || (v[0] - u[0]) * (w[0] - u[0]) + (v[1] - u[1]) * (w[1] - u[1]) < 0.
                {
                    continue;
                }
                return Err(D3DERR_INVALIDCALL);
            }
            if area([p, q, r]) * area([p, q, s]) <= 0. && area([r, s, p]) * area([r, s, q]) <= 0. {
                return Err(D3DERR_INVALIDCALL);
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Chart {
    low: Point,
    high: Point,
    orientation: f64,
}

impl Chart {
    fn size(self) -> Point {
        [self.high[0] - self.low[0], self.high[1] - self.low[1]]
    }
}

// Only the first two lanes belong to the chart. Keep any extra components
// of FLOAT3/4, FLOAT16_4, SHORT4N and USHORT4N byte-for-byte unchanged.
#[derive(Clone, Copy)]
struct Pair(u8);

impl Pair {
    fn bytes(self) -> usize {
        if self.0 <= 3 {
            8
        } else {
            4
        }
    }
    fn step(self) -> f64 {
        match self.0 {
            9 | 10 => 1.0 / 32767.,
            11 | 12 => 1.0 / 65535.,
            // Largest half-precision step in [0,1].
            15 | 16 => 1.0 / 2048.,
            _ => 0.0,
        }
    }
    fn encode(self, [u, v]: [f32; 2]) -> Hr<[u8; 8]> {
        let mut bytes = [0u8; 8];
        pack_field(self.0, [u, v, 0., 0.], &mut bytes[..self.bytes()])?;
        Ok(bytes)
    }
    fn decode(self, bytes: &[u8]) -> Hr<[f32; 2]> {
        let [u, v, _, _] = unpack(self.0, &bytes[..self.bytes()])?;
        Ok([u, v])
    }
}

struct Input {
    offset: usize,
    format: Pair,
    uv: Vec<Point>,
    chart: Vec<u32>,
    bounds: Vec<Chart>,
}

impl Input {
    fn read(mesh: &Geometry, adjacency: &[Face], ids: Option<Vec<u32>>, index: u32) -> Hr<Self> {
        let nv = mesh.vertices.len() / mesh.layout.stride;
        let sentinel = if mesh.options & 1 != 0 {
            u32::MAX
        } else {
            u16::MAX as u32
        };
        if validate_topology(&mesh.faces, adjacency, nv as u32, sentinel)?.is_some() {
            return Err(D3DERR_INVALIDCALL);
        }
        let position = one(&mesh.layout, 0, 0)?;
        let tex = one(&mesh.layout, 5, index as u8)?;
        if matches!(position.elem_type, 0 | 1 | 6 | 9 | 11 | 15)
            || !matches!(tex.elem_type, 1..=3 | 9..=12 | 15 | 16)
        {
            log::warn!(
                "D3DXUVAtlasPack requires 3D positions and a float or normalized 16-bit UV pair"
            );
            return Err(D3DERR_INVALIDCALL);
        }
        let offset = tex.offset as usize;
        let format = Pair(tex.elem_type);
        // Writing the UV pair must not change any aliased declaration field.
        if mesh.layout.attributes().iter().any(|&e| {
            let start = e.offset as usize;
            let end = start + TYPE_SIZE[e.elem_type as usize] as usize;
            (e.usage != 5 || e.usage_index != tex.usage_index)
                && start < offset + format.bytes()
                && offset < end
        }) {
            return Err(D3DERR_INVALIDCALL);
        }
        let (labels, n) = groups(adjacency, ids)?;
        let mut bounds = reserve(n)?;
        bounds.resize(
            n,
            Chart {
                low: [f64::INFINITY; 2],
                high: [f64::NEG_INFINITY; 2],
                orientation: 0.,
            },
        );
        let mut chart = reserve(nv)?;
        let mut uv = reserve(nv)?;
        chart.resize(nv, NONE);
        uv.resize(nv, [0.; 2]);
        let stride = mesh.layout.stride;
        for (face, &vertices) in mesh.faces.iter().enumerate() {
            let label = labels[face];
            let bound = &mut bounds[label as usize];
            for id in vertices.map(|i| i as usize) {
                if chart[id] == label {
                    continue;
                }
                if chart[id] != NONE {
                    // Packing cannot split a vertex shared by two charts.
                    return Err(D3DERR_INVALIDCALL);
                }
                let record = &mesh.vertices[id * stride..(id + 1) * stride];
                let xyz = components(record, position)?;
                let [u, v, _, _] = components(record, tex)?;
                if !xyz[..3].iter().all(|p| p.is_finite()) || !u.is_finite() || !v.is_finite() {
                    return Err(D3DERR_INVALIDCALL);
                }
                chart[id] = label;
                uv[id] = [u as f64, v as f64];
                for k in 0..2 {
                    bound.low[k] = bound.low[k].min(uv[id][k]);
                    bound.high[k] = bound.high[k].max(uv[id][k]);
                }
            }
            let signed = area(vertices.map(|i| uv[i as usize]));
            if signed == 0. || signed * bound.orientation < 0. {
                return Err(D3DERR_INVALIDCALL);
            }
            bound.orientation = signed.signum();
        }
        validate_edges(mesh, adjacency, &labels, &uv)?;
        Ok(Self {
            offset,
            format,
            uv,
            chart,
            bounds,
        })
    }
}

#[derive(Clone, Copy)]
struct Item {
    chart: usize,
    rotated: bool,
    extent: Point,
}

#[derive(Clone, Copy, Default)]
struct Placement {
    origin: Point,
    rotated: bool,
}

struct Sheet {
    size: Point,
    minimum: f64,
    gap: Point,
}

impl Sheet {
    fn new(width: u32, height: u32, gutter: f32) -> Hr<Self> {
        if width == 0 || height == 0 || gutter < 0. || !gutter.is_finite() {
            return Err(D3DERR_INVALIDCALL);
        }
        let size = [width as f64, height as f64];
        // The API scales the normalized gap along *both* axes by width.
        // Reserve a small rounding allowance so writing FLOAT coordinates
        // cannot shrink the requested separation.
        let minimum = gutter as f64 / size[0];
        let distance = minimum + 2.0 * f64::from(f32::EPSILON);
        Ok(Self {
            size,
            minimum,
            gap: size.map(|n| n * distance),
        })
    }

    // Each row is as tall as its first (tallest) chart. Comparing the four
    // orientation policies keeps the search linear in the number of charts
    // per trial without changing relative chart dimensions.
    fn layout(&self, items: &[Item], scale: f64, mut output: Option<&mut [Placement]>) -> bool {
        let (mut x, mut y, mut height) = (0.0, 0.0, 0.0);
        for item in items {
            let [w, h] = item.extent.map(|n| n * scale);
            if w > self.size[0] || h > self.size[1] {
                return false;
            }
            if x + w > self.size[0] {
                y += height + self.gap[1];
                x = 0.;
                height = 0.;
            }
            if y + h > self.size[1] {
                return false;
            }
            if let Some(placements) = output.as_deref_mut() {
                placements[item.chart] = Placement {
                    origin: [x, y],
                    rotated: item.rotated,
                };
            }
            height = height.max(h);
            x += w + self.gap[0];
        }
        true
    }

    unsafe fn fit(&self, charts: &[Chart], progress: &mut Progress) -> Hr<(f64, Vec<Placement>)> {
        let mut items = reserve(charts.len())?;
        let mut best = reserve(charts.len())?;
        best.resize(charts.len(), Placement::default());
        let mut scale = 0.;
        for policy in 0..TURNS {
            items.clear();
            let mut upper = f64::INFINITY;
            for (chart, bounds) in charts.iter().enumerate() {
                let [w, h] = bounds.size();
                let rotated = match policy {
                    0 => false,
                    1 => true,
                    2 => h > w,
                    _ => w > h,
                };
                let extent = if rotated { [h, w] } else { [w, h] };
                upper = upper
                    .min(self.size[0] / extent[0])
                    .min(self.size[1] / extent[1]);
                items.push(Item {
                    chart,
                    rotated,
                    extent,
                });
            }
            items.sort_unstable_by(|a, b| {
                b.extent[1]
                    .total_cmp(&a.extent[1])
                    .then(b.extent[0].total_cmp(&a.extent[0]))
                    .then(a.chart.cmp(&b.chart))
            });
            let mut lower = 0.;
            for pass in 0..STEPS {
                let trial = if pass == 0 {
                    upper
                } else {
                    (lower + upper) * 0.5
                };
                if self.layout(&items, trial, None) {
                    lower = trial;
                } else {
                    upper = trial;
                }
                if lower == upper {
                    progress.update(1 + (policy + 1) * STEPS)?;
                    break;
                }
                progress.update(2 + policy * STEPS + pass)?;
            }
            if lower > scale && self.layout(&items, lower, Some(&mut best)) {
                scale = lower;
            }
        }
        if scale <= 0.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok((scale, best))
    }

    fn quantized(mut self, format: Pair) -> Self {
        for k in 0..2 {
            self.gap[k] += format.step() * self.size[k];
        }
        self
    }

    fn check_separation(
        &self,
        input: &Input,
        placements: &[Placement],
        decoded: &[[f32; 2]],
    ) -> Hr<()> {
        // Validate the actual encoded values, including gutters between rows.
        let mut bounds = reserve(placements.len())?;
        bounds.resize(
            placements.len(),
            ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]),
        );
        for (i, &id) in input.chart.iter().enumerate() {
            if id == NONE {
                continue;
            }
            let (low, high) = &mut bounds[id as usize];
            for k in 0..2 {
                let v = decoded[i][k] as f64;
                low[k] = low[k].min(v);
                high[k] = high[k].max(v);
            }
        }
        let mut order = reserve(placements.len())?;
        order.extend(0..placements.len());
        order.sort_unstable_by(|&i, &j| {
            let (a, b) = (placements[i].origin, placements[j].origin);
            a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0]))
        });
        let mut previous = f64::NEG_INFINITY;
        for row in order.chunk_by(|&a, &b| placements[a].origin[1] == placements[b].origin[1]) {
            let mut end = f64::NEG_INFINITY;
            let mut bottom = f64::NEG_INFINITY;
            for &i in row {
                let (low, high) = bounds[i];
                if low[0] - end < self.minimum || low[1] - previous < self.minimum {
                    log::warn!(
                        "D3DXUVAtlasPack quantized chart {i} is closer than the requested gutter"
                    );
                    return Err(D3DERR_INVALIDCALL);
                }
                end = high[0];
                bottom = bottom.max(high[1]);
            }
            previous = bottom;
        }
        Ok(())
    }

    fn project(
        &self,
        mesh: &Geometry,
        input: &Input,
        scale: f64,
        placements: &[Placement],
    ) -> Hr<Vec<[f32; 2]>> {
        let mut result = reserve(input.uv.len())?;
        for (&uv, &label) in input.uv.iter().zip(&input.chart) {
            if label == NONE {
                result.push([0.; 2]);
                continue;
            }
            let bounds = input.bounds[label as usize];
            let place = placements[label as usize];
            let local = if place.rotated {
                [bounds.high[1] - uv[1], uv[0] - bounds.low[0]]
            } else {
                [uv[0] - bounds.low[0], uv[1] - bounds.low[1]]
            };
            let packed = std::array::from_fn(|k| {
                ((place.origin[k] + scale * local[k]) / self.size[k]) as f32
            });
            if !packed.iter().all(|v| (0.0..=1.0).contains(v)) {
                return Err(D3DERR_INVALIDCALL);
            }
            result.push(input.format.decode(&input.format.encode(packed)?)?);
        }
        // Tiny charts must not vanish or reverse orientation after the
        // final rounding to the mesh's actual texture coordinate format.
        for &face in &mesh.faces {
            let sign = input.bounds[input.chart[face[0] as usize] as usize].orientation;
            let triangle = face.map(|id| result[id as usize].map(f64::from));
            if area(triangle) * sign <= 0.0 {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        self.check_separation(input, placements, &result)?;
        Ok(result)
    }
}

unsafe fn commit(mesh: Mesh, source: &Geometry, input: &Input, result: &[[f32; 2]]) -> Hr<()> {
    // Progress and ID3DXBuffer callbacks are guest calls. Verify that the
    // declaration, extents and target values still agree before writing.
    if mesh.get(4)? as usize != source.faces.len() || mesh.get(5)? as usize != result.len() {
        return Err(D3DERR_INVALIDCALL);
    }
    let stride = mesh.get(8)? as usize;
    if stride < source.layout.stride || result.len() * stride > MAX_BUFFER {
        return Err(D3DERR_INVALIDCALL);
    }
    let current = mesh.declaration(false)?;
    let layout = Layout::read(current.as_ptr())?;
    if layout.attributes() != source.layout.attributes() {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut encoded = reserve(result.len())?;
    let size = input.format.bytes();
    for &uv in result {
        encoded.push(input.format.encode(uv)?);
    }
    mesh.with_buffer(BASE_LOCK_VERTEX, 0, |p| {
        checked_range(p, result.len() * stride, false)?;
        checked_range(p, result.len() * stride, true)?;
        let pair = |i: usize| p.add(i * stride + input.offset);
        for (i, &id) in input.chart.iter().enumerate() {
            if id == NONE {
                continue;
            }
            let offset = i * source.layout.stride + input.offset;
            let mut current = [0u8; 8];
            std::ptr::copy_nonoverlapping(pair(i), current.as_mut_ptr(), size);
            if current[..size] != source.vertices[offset..offset + size] {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        for (i, uv) in encoded.iter().enumerate() {
            if input.chart[i] != NONE {
                std::ptr::copy_nonoverlapping(uv.as_ptr(), pair(i), size);
            }
        }
        Ok(())
    })
}

unsafe fn pack_mesh(
    mesh: Mesh,
    sheet: Sheet,
    index: u32,
    adjacency: *const u32,
    mut progress: Progress,
    partition: Object,
) -> Hr<()> {
    if index > 15 || adjacency.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    if progress.cb.address != 0 {
        progress.cb.check()?;
        if !(0.0..=1.0).contains(&progress.frequency) {
            return Err(D3DERR_INVALIDCALL);
        }
    }
    let source = Geometry::read_base(mesh)?;
    let nf = source.faces.len();
    let nv = source.vertices.len() / source.layout.stride;
    // Simultaneous per-vertex coordinate arrays and worst-case one chart
    // per face, including the sorted trial and final placement records.
    if nv * 40 + nf * 160 > MAX_BUFFER {
        return Err(E_OUTOFMEMORY);
    }
    let adjacency = read_index_buffer(adjacency.cast(), nf as u32, true)?;
    let ids = partition_ids(partition, nf)?;
    let input = Input::read(&source, &adjacency, ids, index)?;
    let sheet = sheet.quantized(input.format);
    progress.update(0)?;
    progress.update(1)?;
    let (scale, placements) = sheet.fit(&input.bounds, &mut progress)?;
    let result = sheet.project(&source, &input, scale, &placements)?;
    progress.update(TOTAL)?;
    if progress.cb.address != 0 || !partition.is_null() {
        let wide = source.options & 1 != 0;
        if mesh.get(4)? as usize != nf || (mesh.get(9)? & 1 != 0) != wide {
            return Err(D3DERR_INVALIDCALL);
        }
        mesh.with_buffer(BASE_LOCK_INDEX, 0x10, |p| {
            if read_index_buffer(p.cast(), nf as u32, wide)? != source.faces {
                return Err(D3DERR_INVALIDCALL);
            }
            Ok(())
        })?;
    }
    commit(mesh, &source, &input, &result)
}

pub(super) unsafe extern "win64" fn pack(
    mesh: Object,
    width: u32,
    height: u32,
    gutter: f32,
    index: u32,
    adjacency: *const u32,
    callback: usize,
    frequency: f32,
    context: Object,
    flags: u32,
    partition: Object,
) -> HRESULT {
    if mesh.is_null() || flags != 0 {
        return D3DERR_INVALIDCALL;
    }
    let sheet = match Sheet::new(width, height, gutter) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let progress = Progress {
        cb: Callback {
            address: callback,
            context,
        },
        frequency,
        last: 0.,
    };
    pack_mesh(Mesh(mesh), sheet, index, adjacency, progress, partition)
        .err()
        .unwrap_or(S_OK)
}

// Gutter is in XMM3. Callback frequency is the low FLOAT of stack slot 8.
// The context, flags and partition pointer occupy slots 9, 10 and 11.
crate::win64_bridge!(fn pack(
    Object,u32,u32,f32,u32,*const u32,usize,f32,Object,u32,Object
)->HRESULT);

#[cfg(test)]
mod tests {
    use super::super::{
        blob,
        mesh_object::{tests::TestDevice, Interface},
    };
    use super::*;
    use crate::com::{com_call_release, register_vtable};
    use crate::types::E_FAIL;
    use std::ptr::{addr_of_mut, null, null_mut};

    const ADJ: [Face; 4] = [
        [NONE, 1, NONE],
        [0, NONE, NONE],
        [NONE, 3, NONE],
        [2, NONE, NONE],
    ];
    const ABORT: HRESULT = 0x80004004u32 as i32;

    fn charts() -> Geometry {
        let layout = unsafe { Layout::from_fvf(0x202).unwrap() };
        let mut vertices = Vec::new();
        for i in 0..9 {
            let x = (i % 2) as f32;
            let y = (i / 2 % 2) as f32;
            // Preserve the first UV set and the ninth unused record.
            for v in [
                x + (i / 4) as f32 * 2.,
                y,
                0.,
                i as f32,
                0.125,
                2. + 3. * x,
                4. + 3. * y,
            ] {
                vertices.extend_from_slice(&v.to_le_bytes());
            }
        }
        Geometry {
            layout,
            vertices,
            faces: vec![[0, 1, 2], [2, 1, 3], [4, 5, 6], [6, 5, 7]],
            attributes: vec![0, 0, 2, 2],
            options: 0x110,
        }
    }

    unsafe fn with_mesh(f: impl FnOnce(Object, &TestDevice)) {
        let mut device = TestDevice::new();
        let owner: Interface = charts().create(device.ptr(), 0x110).unwrap();
        f(owner.ptr(), &device);
        drop(owner);
        assert_eq!((device.refs(), device.live.get()), (1, 0));
    }

    #[derive(Default)]
    struct Status {
        values: Vec<f32>,
        stop: usize,
        mutate: Object,
    }

    unsafe extern "win64" fn progress(value: f32, context: *mut Status) -> HRESULT {
        let status = &mut *context;
        status.values.push(value);
        if value == 1. && !status.mutate.is_null() {
            if Mesh(status.mutate)
                .with_buffer(BASE_LOCK_VERTEX, 0, |p| {
                    p.add(20).cast::<f32>().write_unaligned(99.);
                    Ok(())
                })
                .is_err()
            {
                return E_FAIL;
            }
        }
        if status.stop == status.values.len() {
            1
        } else {
            S_OK
        }
    }
    crate::win64_bridge!(fn progress(f32,*mut Status)->HRESULT);

    fn callback() -> usize {
        register_vtable([crate::bridge_entry!(progress) as usize])[0]
    }

    fn partition(values: &[u32]) -> Object {
        blob::new(values.iter().copied().flat_map(u32::to_le_bytes).collect())
    }

    fn uv_at(mesh: &Geometry, id: usize) -> [f32; 2] {
        let i = id * mesh.layout.stride + 20;
        unsafe {
            mesh.vertices
                .as_ptr()
                .add(i)
                .cast::<[f32; 2]>()
                .read_unaligned()
        }
    }

    #[test]
    fn bridge_preserves_gutter_stack_float_and_partition_and_only_updates_selected_pairs() {
        unsafe {
            with_mesh(|mesh, _| {
                let ids = partition(&[33, 33, 91, 91]);
                let mut bytes = [0xcdu8; 50];
                let links = bytes.as_mut_ptr().add(1).cast::<[Face; 4]>();
                links.write_unaligned(ADJ);
                let mut status = Status::default();
                let context = addr_of_mut!(status).cast::<c_void>();
                #[cfg(target_arch = "aarch64")]
                let hr = pack::bridge(
                    mesh as u64,
                    100,
                    50,
                    0,
                    1,
                    links as u64,
                    callback() as u64,
                    0xaaaa_aaaa_0000_0000 | 0.25f32.to_bits() as u64,
                    context as u64,
                    0,
                    ids as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0.,
                    0.,
                    0.,
                    f64::from_bits(0xfeed_beef_0000_0000 | 10f32.to_bits() as u64),
                );
                #[cfg(not(target_arch = "aarch64"))]
                let hr = pack(
                    mesh,
                    100,
                    50,
                    10.,
                    1,
                    links.cast(),
                    callback(),
                    0.25,
                    context,
                    0,
                    ids,
                );
                assert_eq!(hr, S_OK);
                assert_eq!(com_call_release(ids), 0);
                assert_eq!(status.values.first(), Some(&0.));
                assert_eq!(status.values.last(), Some(&1.));
                assert!(status.values.len() >= 3 && status.values.len() <= 5);
                assert!(status.values.windows(2).all(|v| v[0] < v[1]));
                let packed = Geometry::read(Mesh(mesh)).unwrap();
                let original = charts();
                for i in 0..8 {
                    let j = i * 28;
                    assert_eq!(packed.vertices[j..j + 20], original.vertices[j..j + 20]);
                    assert!(uv_at(&packed, i).iter().all(|v| (0.0..=1.0).contains(v)));
                }
                assert_eq!(packed.vertices[224..], original.vertices[224..]);
                assert_eq!(packed.faces, original.faces);
                assert_eq!(packed.attributes, original.attributes);
                let extent = uv_at(&packed, 3);
                let gap = uv_at(&packed, 4)[0] - extent[0];
                assert!((0.1..0.101).contains(&gap));
                assert!((extent[0] * 100. - extent[1] * 50.).abs() < 1e-4);
                assert_eq!((bytes[0], bytes[49]), (0xcd, 0xcd));
            })
        }
    }

    #[test]
    fn disjoint_charts_can_be_derived_from_adjacency_and_rotated() {
        let mut src = charts();
        for i in 0..8 {
            let mut uv = uv_at(&src, i);
            uv[0] *= 4.;
            let j = i * 28 + 20;
            src.vertices[j..j + 4].copy_from_slice(&uv[0].to_le_bytes());
        }
        let input = Input::read(&src, &ADJ, None, 1).unwrap();
        assert_eq!(input.bounds.len(), 2);
        let sheet = Sheet::new(50, 100, 5.).unwrap();
        let mut status = Progress {
            cb: Callback {
                address: 0,
                context: null_mut(),
            },
            frequency: 0.,
            last: 0.,
        };
        let (scale, places) = unsafe { sheet.fit(&input.bounds, &mut status).unwrap() };
        assert!(places.iter().all(|p| p.rotated));
        let result = sheet.project(&src, &input, scale, &places).unwrap();
        assert!(result[1][1] > result[0][1]);
        assert!(result[0][0] > result[2][0]);
        assert!(result[6][0] - result[0][0] >= 0.1);
        for face in src.faces {
            assert!(area(face.map(|i| result[i as usize].map(f64::from))) > 0.);
        }
    }

    #[test]
    fn cancellation_and_reentrant_vertex_changes_do_not_commit_stale_data() {
        unsafe {
            with_mesh(|mesh, _| {
                let invoke = |s: &mut Status| {
                    pack(
                        mesh,
                        100,
                        50,
                        2.,
                        1,
                        ADJ.as_ptr().cast(),
                        callback(),
                        0.25,
                        (s as *mut Status).cast(),
                        0,
                        null_mut(),
                    )
                };
                let mut status = Status {
                    stop: 2,
                    ..Status::default()
                };
                assert_eq!(invoke(&mut status), ABORT);
                assert_eq!(status.values.len(), 2);
                assert_eq!(
                    Geometry::read_base(Mesh(mesh)).unwrap().vertices,
                    charts().vertices
                );
                let mut status = Status {
                    mutate: mesh,
                    ..Status::default()
                };
                assert_eq!(invoke(&mut status), D3DERR_INVALIDCALL);
                assert_eq!(status.values.last(), Some(&1.));
                let mut edited = charts();
                edited.vertices[20..24].copy_from_slice(&99.0f32.to_le_bytes());
                assert_eq!(
                    Geometry::read_base(Mesh(mesh)).unwrap().vertices,
                    edited.vertices
                );
            })
        }
    }

    #[test]
    fn malformed_chart_metadata_and_unavailable_locks_fail_without_publication() {
        unsafe {
            with_mesh(|mesh, device| {
                let adjacency = ADJ.as_ptr().cast();
                let run = |gap, index, adj, cb, freq, flags, buffer| {
                    pack(
                        mesh,
                        100,
                        50,
                        gap,
                        index,
                        adj,
                        cb,
                        freq,
                        null_mut(),
                        flags,
                        buffer,
                    )
                };
                for values in [&[0, 0, 1][..], &[0, 1, 2, 2][..], &[1, 1, 1, 1][..]] {
                    let buf = partition(values);
                    assert_eq!(run(2., 1, adjacency, 0, 0., 0, buf), D3DERR_INVALIDCALL);
                    assert_eq!(com_call_release(buf), 0);
                }
                for gap in [f32::NAN, -1., f32::INFINITY, 101.] {
                    assert_eq!(
                        run(gap, 1, adjacency, 0, 0., 0, null_mut()),
                        D3DERR_INVALIDCALL
                    );
                }
                assert_eq!(
                    run(2., 0, adjacency, 0, 0., 0, null_mut()),
                    D3DERR_INVALIDCALL
                );
                assert_eq!(
                    run(2., 2, adjacency, 0, 0., 0, null_mut()),
                    D3DERR_INVALIDCALL
                );
                assert_eq!(run(2., 1, null(), 0, 0., 0, null_mut()), D3DERR_INVALIDCALL);
                assert_eq!(
                    run(2., 1, adjacency, 0, 0., 1, null_mut()),
                    D3DERR_INVALIDCALL
                );
                assert_eq!(
                    run(2., 1, adjacency, 1, 0., 0, null_mut()),
                    D3DERR_INVALIDCALL
                );
                assert_eq!(
                    run(2., 1, adjacency, callback(), f32::NAN, 0, null_mut()),
                    D3DERR_INVALIDCALL
                );
                for slot in [11, 12] {
                    device.fail.set(slot);
                    assert_eq!(run(2., 1, adjacency, 0, 0., 0, null_mut()), E_FAIL);
                }
                device.fail.set(0);
                assert_eq!(
                    Geometry::read_base(Mesh(mesh)).unwrap().vertices,
                    charts().vertices
                );
            })
        }
    }

    #[test]
    fn folded_and_overlapping_boundaries_are_rejected() {
        let mut src = charts();
        let index = 28 * 3 + 20;
        src.vertices[index..index + 4].copy_from_slice(&0.0f32.to_le_bytes());
        assert_eq!(
            Input::read(&src, &ADJ, None, 1).err(),
            Some(D3DERR_INVALIDCALL)
        );

        // A bow-shaped boundary with two crossing, non-adjacent edges.
        let src = charts();
        let vertices = [
            [0., 0.],
            [1., 1.],
            [1., 0.],
            [0., 1.],
            [0., 0.],
            [1., 0.],
            [0., 1.],
            [1., 1.],
        ];
        assert_eq!(
            validate_edges(&src, &ADJ, &[0, 0, 1, 1], &vertices),
            Err(D3DERR_INVALIDCALL)
        );
    }

    #[test]
    fn rectangular_atlases_retain_width_scaled_gap_across_many_rows() {
        let charts: Vec<_> = (0..47)
            .map(|i| Chart {
                low: [0., 0.],
                high: [(i % 7 + 1) as f64, (i * 17 % 11 + 1) as f64],
                orientation: 1.,
            })
            .collect();
        for (width, height) in [(512, 256), (256, 512), (1024, 1024)] {
            let sheet = Sheet::new(width, height, 2.5).unwrap();
            let mut status = Progress {
                cb: Callback {
                    address: 0,
                    context: null_mut(),
                },
                frequency: 0.,
                last: 0.,
            };
            let (scale, layout) = unsafe { sheet.fit(&charts, &mut status).unwrap() };
            let mut boxes: Vec<[[f32; 2]; 2]> = Vec::new();
            for (i, place) in layout.iter().enumerate() {
                let mut extent = charts[i].size();
                if place.rotated {
                    extent.swap(0, 1);
                }
                let low: [f32; 2] =
                    std::array::from_fn(|k| (place.origin[k] / sheet.size[k]) as f32);
                let high: [f32; 2] = std::array::from_fn(|k| {
                    ((place.origin[k] + extent[k] * scale) / sheet.size[k]) as f32
                });
                assert!((0..2).all(|k| low[k] >= 0.0 && low[k] < high[k] && high[k] <= 1.0));
                for [a, b] in &boxes {
                    let distance = 2.5 / width as f32;
                    assert!((0..2).any(|k| low[k] - b[k] >= distance || a[k] - high[k] >= distance));
                }
                boxes.push([low, high]);
            }
        }
    }

    fn packed_chart(kind: u8, tiny: bool) -> Geometry {
        let mut src = charts();
        src.layout.elements[2].elem_type = kind;
        src.layout = unsafe { Layout::read(src.layout.elements.as_ptr()).unwrap() };
        let mut vertices = vec![0x5au8; 9 * src.layout.stride];
        for i in 0..9 {
            let start = i * src.layout.stride;
            vertices[start..start + 20].copy_from_slice(&src.vertices[i * 28..i * 28 + 20]);
            let size = if tiny && i >= 4 { 1.0 / 16384. } else { 1. };
            let xy = [(i % 2) as f32 * size, (i / 2 % 2) as f32 * size];
            vertices[start + 20..start + 24].copy_from_slice(&Pair(kind).encode(xy).unwrap()[..4]);
        }
        src.vertices = vertices;
        src
    }

    #[test]
    fn packed_coordinates_keep_the_rounded_gutter_and_untouched_extra_lanes() {
        unsafe {
            let mut dev = TestDevice::new();
            for kind in [9, 10, 11, 12, 15, 16] {
                let src = packed_chart(kind, false);
                let owner = src.create(dev.ptr(), 0x110).unwrap();
                assert_eq!(
                    pack(
                        owner.ptr(),
                        100,
                        50,
                        10.,
                        1,
                        ADJ.as_ptr().cast(),
                        0,
                        0.,
                        null_mut(),
                        0,
                        null_mut()
                    ),
                    S_OK
                );
                let dst = Geometry::read_base(Mesh(owner.ptr())).unwrap();
                let stride = src.layout.stride;
                let mut uv = [[0f32; 2]; 8];
                for i in 0..8 {
                    let j = i * stride;
                    assert_eq!(dst.vertices[j..j + 20], src.vertices[j..j + 20]);
                    assert_eq!(
                        dst.vertices[j + 24..j + stride],
                        src.vertices[j + 24..j + stride]
                    );
                    uv[i] = Pair(kind).decode(&dst.vertices[j + 20..j + 24]).unwrap();
                }
                assert_eq!(dst.vertices[8 * stride..], src.vertices[8 * stride..]);
                assert!((0.1..0.102).contains(&(uv[4][0] - uv[3][0])));
                assert!(uv[3][0] > 0.448 && uv[3][1] > 0.898);
            }
            assert_eq!((dev.refs(), dev.live.get()), (1, 0));
        }
    }

    #[test]
    fn half_rounding_cannot_collapse_a_tiny_chart_or_shrink_the_requested_gap() {
        unsafe {
            let mut dev = TestDevice::new();
            let src = packed_chart(15, true);
            let owner = src.create(dev.ptr(), 0x110).unwrap();
            assert_eq!(
                pack(
                    owner.ptr(),
                    100,
                    50,
                    10.,
                    1,
                    ADJ.as_ptr().cast(),
                    0,
                    0.,
                    null_mut(),
                    0,
                    null_mut()
                ),
                D3DERR_INVALIDCALL
            );
            let dst = Geometry::read_base(Mesh(owner.ptr())).unwrap();
            assert_eq!(dst.vertices, src.vertices);
        }
        let src = packed_chart(15, false);
        let input = Input::read(&src, &ADJ, None, 1).unwrap();
        let sheet = Sheet::new(100, 50, 10.).unwrap().quantized(input.format);
        let placements = [
            Placement::default(),
            Placement {
                origin: [54., 0.],
                rotated: false,
            },
        ];
        // Both triangles keep their area but the neighboring rectangles
        // would have a gap of only 9 pixels after encoding.
        assert_eq!(
            sheet.project(&src, &input, 45., &placements).err(),
            Some(D3DERR_INVALIDCALL)
        );
    }
}
