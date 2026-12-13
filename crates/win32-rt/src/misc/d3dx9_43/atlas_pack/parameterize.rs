//! Unfold a connected mesh across shared edges. Each added face keeps its
//! two edge lengths and goes on the opposite side of the common edge. A
//! seam is required when a cycle fails to close or a triangle folds over
//! the current chart. Split vertices at chart seams before final packing.

use super::*;
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
};

type World = [f64; 3];
type Triangle = [Point; 3];

fn diff(a: World, b: World) -> World {
    std::array::from_fn(|i| a[i] - b[i])
}
fn dot(a: World, b: World) -> f64 {
    a.into_iter().zip(b).map(|(x, y)| x * y).sum()
}
fn length(a: World, b: World) -> f64 {
    let d = diff(a, b);
    dot(d, d).sqrt()
}

fn unfold(xyz: [World; 3], edge: usize, a: Point, b: Point) -> Hr<Triangle> {
    let (i, j, k) = (edge, (edge + 1) % 3, (edge + 2) % 3);
    let ab = diff(xyz[j], xyz[i]);
    let ac = diff(xyz[k], xyz[i]);
    let len = dot(ab, ab).sqrt();
    if len == 0. {
        return Err(D3DERR_INVALIDCALL);
    }
    let x = dot(ab, ac) / len;
    let y2 = dot(ac, ac) - x * x;
    if y2 <= 0. {
        return Err(D3DERR_INVALIDCALL);
    }
    let y = y2.sqrt();
    let dx = (b[0] - a[0]) / len;
    let dy = (b[1] - a[1]) / len;
    if ((dx * dx + dy * dy) - 1.).abs() > 1e-6 {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut points = [[0.; 2]; 3];
    points[i] = a;
    points[j] = b;
    points[k] = [a[0] + dx * x - dy * y, a[1] + dy * x + dx * y];
    Ok(points)
}

// Triangles are counterclockwise. On an outer separating edge all three
// opposite points are outside or coincident, so mere contact is allowed.
fn overlaps(a: Triangle, b: Triangle) -> bool {
    let scale = area(a).abs().min(area(b).abs()) * 1e-10;
    let outside = |s: Triangle, t: Triangle| {
        (0..3).any(|i| t.iter().all(|&p| area([s[i], s[(i + 1) % 3], p]) <= scale))
    };
    !outside(a, b) && !outside(b, a)
}

fn pair(edges: &[Face], f: usize, e: usize) -> Hr<(usize, usize)> {
    let other = edges[f][e] as usize;
    let opposite = edges
        .get(other)
        .and_then(|face| face.iter().position(|&i| i as usize == f))
        .ok_or(D3DERR_INVALIDCALL)?;
    Ok((other, opposite))
}

pub(super) struct Mapping {
    pub geom: Geometry,
    pub labels: Vec<u32>,
    pub adjacency: Vec<Face>,
    pub remap: Vec<u32>,
    pub count: u32,
    pub stretch: f32,
}

struct Charts<'a> {
    src: &'a Geometry,
    positions: Vec<World>,
    edges: &'a [Face],
    forced: &'a [Face],
    labels: Vec<u32>,
    uv: Vec<Triangle>,
    comparisons: usize,
    flags: u32,
    stretch: f64,
}

impl Charts<'_> {
    fn points(&self, f: usize) -> [World; 3] {
        self.src.faces[f].map(|i| self.positions[i as usize])
    }

    fn mandatory(&self, f: usize, e: usize) -> Hr<bool> {
        let (other, j) = pair(self.edges, f, e)?;
        Ok(self.forced[f][e] != NONE || self.forced[other][j] != NONE)
    }

    fn add_chart(&mut self, seed: usize, chart: u32) -> Hr<()> {
        let mut queue = BinaryHeap::new();
        let mut placed = Vec::new();
        let mut coordinates = HashMap::<u32, Point>::new();
        queue.push((true, 0u64, Reverse(seed), Reverse(3usize)));
        while let Some((required, _, Reverse(f), Reverse(edge))) = queue.pop() {
            if self.labels[f] != NONE {
                if required && self.labels[f] != chart {
                    return Err(D3DERR_INVALIDCALL);
                }
                continue;
            }
            let xyz = self.points(f);
            let mut tri = if edge == 3 {
                unfold(xyz, 0, [0., 0.], [length(xyz[0], xyz[1]), 0.])?
            } else {
                let (parent, rev) = pair(self.edges, f, edge)?;
                let p = self.uv[parent];
                unfold(xyz, edge, p[(rev + 1) % 3], p[rev])?
            };
            let mut incompatible = false;
            for (corner, &id) in self.src.faces[f].iter().enumerate() {
                if let Some(&old) = coordinates.get(&id) {
                    let p = tri[corner];
                    let delta = (p[0] - old[0]).hypot(p[1] - old[1]);
                    let scale = length(xyz[corner], xyz[(corner + 1) % 3]);
                    if delta > scale * (1e-8 + self.stretch * 0.1) {
                        incompatible = true;
                        break;
                    }
                    tri[corner] = old;
                }
            }
            if !incompatible {
                for &id in &placed {
                    self.comparisons = self.comparisons.checked_sub(1).ok_or(E_OUTOFMEMORY)?;
                    if overlaps(self.uv[id], tri) {
                        incompatible = true;
                        break;
                    }
                }
            }
            if incompatible || area(tri) <= 0. {
                if required {
                    return Err(D3DERR_INVALIDCALL);
                }
                continue;
            }
            self.labels[f] = chart;
            self.uv[f] = tri;
            for (i, &id) in self.src.faces[f].iter().enumerate() {
                coordinates.insert(id, tri[i]);
            }
            placed.push(f);
            for e in 0..3 {
                if self.edges[f][e] == NONE {
                    if self.forced[f][e] != NONE {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    continue;
                }
                let (other, rev) = pair(self.edges, f, e)?;
                let required = self.mandatory(f, e)?;
                if self.labels[other] == NONE {
                    // Quality mode traverses long shared edges first.
                    let priority = if self.flags & 2 != 0 {
                        length(xyz[e], xyz[(e + 1) % 3]).to_bits()
                    } else {
                        0
                    };
                    queue.push((required, priority, Reverse(other), Reverse(rev)));
                } else if required && self.labels[other] != chart {
                    return Err(D3DERR_INVALIDCALL);
                }
            }
        }
        Ok(())
    }

    fn adjacency(&self) -> Hr<Vec<Face>> {
        let mut result = self.edges.to_vec();
        for (f, face) in result.iter_mut().enumerate() {
            for (i, other) in face.iter_mut().enumerate() {
                if *other == NONE {
                    continue;
                }
                let (g, j) = pair(self.edges, f, i)?;
                if self.labels[f] != self.labels[g]
                    || self.uv[f][i] != self.uv[g][(j + 1) % 3]
                    || self.uv[f][(i + 1) % 3] != self.uv[g][j]
                {
                    if self.mandatory(f, i)? {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    *other = NONE;
                }
            }
        }
        Ok(result)
    }
}

// Relative anisotropy of the affine map from the triangle plane to UV.
// Compare singular values so that chart translation and scale cancel.
fn distortion(xyz: [World; 3], uv: Triangle) -> Hr<f64> {
    let d = length(xyz[0], xyz[1]);
    let [_, _, [x, y]] = unfold(xyz, 0, [0., 0.], [d, 0.])?;
    let u = (uv[1][0] - uv[0][0]) / d;
    let v = (uv[1][1] - uv[0][1]) / d;
    let s = (uv[2][0] - uv[0][0] - u * x) / y;
    let t = (uv[2][1] - uv[0][1] - v * x) / y;
    let high = (u + t).hypot(v - s);
    let low = (u - t).hypot(v + s);
    let value = 2. * low / (high + low);
    if !value.is_finite() {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(if value < 1e-7 { 0. } else { value })
}

pub(super) fn parameterize(
    src: &Geometry,
    edges: &[Face],
    forced: &[Face],
    index: u32,
    flags: u32,
    max_stretch: f32,
) -> Hr<Mapping> {
    let nf = src.faces.len();
    let stride = src.layout.stride;
    let nv = src.vertices.len() / stride;
    let unused = if src.options & 1 != 0 {
        NONE
    } else {
        u16::MAX as u32
    };
    if nf != edges.len()
        || nf != forced.len()
        || validate_topology(&src.faces, edges, nv as u32, unused)?.is_some()
    {
        return Err(D3DERR_INVALIDCALL);
    }
    if nf * (3 * stride + 196) + nv * 24 > MAX_BUFFER {
        return Err(E_OUTOFMEMORY);
    }
    let position = one(&src.layout, 0, 0)?;
    let tex = one(&src.layout, 5, index as u8)?;
    if !matches!(tex.elem_type,1..=3|9..=12|15|16)
        || matches!(position.elem_type, 0 | 1 | 6 | 9 | 11 | 15)
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let format = Pair(tex.elem_type);
    let positions = src
        .vertices
        .chunks_exact(stride)
        .map(|row| {
            let [x, y, z, _] = components(row, position)?;
            if ![x, y, z].iter().all(|v| v.is_finite()) {
                return Err(D3DERR_INVALIDCALL);
            }
            Ok([x, y, z].map(f64::from))
        })
        .collect::<Hr<Vec<_>>>()?;
    let mut charts = Charts {
        src,
        positions,
        edges,
        forced,
        labels: vec![NONE; nf],
        uv: vec![[[0.; 2]; 3]; nf],
        comparisons: 32 * 1024 * 1024,
        flags,
        stretch: f64::from(max_stretch),
    };
    let mut count = 0;
    for f in 0..nf {
        if charts.labels[f] == NONE {
            charts.add_chart(f, count)?;
            count += 1;
        }
    }
    let adjacency = charts.adjacency()?;
    let mut lows = vec![[f64::INFINITY; 2]; count as usize];
    let mut highs = vec![[f64::NEG_INFINITY; 2]; count as usize];
    let mut stretch = 0f64;
    for (f, &triangle) in charts.uv.iter().enumerate() {
        let id = charts.labels[f] as usize;
        stretch = stretch.max(distortion(charts.points(f), triangle)?);
        for p in triangle {
            for i in 0..2 {
                lows[id][i] = lows[id][i].min(p[i]);
                highs[id][i] = highs[id][i].max(p[i]);
            }
        }
    }
    if stretch > max_stretch as f64 {
        return Err(D3DERR_INVALIDCALL);
    }
    let extent = lows
        .iter()
        .zip(&highs)
        .map(|(lo, hi)| (hi[0] - lo[0]).max(hi[1] - lo[1]))
        .fold(0f64, f64::max);
    if extent <= 0. || !extent.is_finite() {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut remap = Vec::new();
    let mut vertices = Vec::new();
    let mut faces = src.faces.clone();
    let mut indices = HashMap::new();
    for (f, face) in faces.iter_mut().enumerate() {
        let chart = charts.labels[f] as usize;
        for (corner, id) in face.iter_mut().enumerate() {
            let key = (*id, chart);
            if let Some(&mapped) = indices.get(&key) {
                *id = mapped;
                continue;
            }
            let original = *id as usize * stride;
            let start = vertices.len() + tex.offset as usize;
            vertices.extend_from_slice(&src.vertices[original..original + stride]);
            let pair = std::array::from_fn(|k| {
                ((charts.uv[f][corner][k] - lows[chart][k]) / extent) as f32
            });
            let encoded = format.encode(pair)?;
            vertices[start..start + format.bytes()].copy_from_slice(&encoded[..format.bytes()]);
            let mapped = remap.len() as u32;
            remap.push(*id);
            indices.insert(key, mapped);
            *id = mapped;
        }
    }
    let options = if remap.len() >= u16::MAX as usize {
        src.options | 1
    } else {
        src.options
    };
    let geom = Geometry {
        layout: src.layout,
        vertices,
        faces,
        attributes: src.attributes.clone(),
        options,
    };
    // Also checks quantized UV orientation and self-intersections.
    Input::read(&geom, &adjacency, Some(charts.labels.clone()), index)?;
    Ok(Mapping {
        geom,
        labels: charts.labels,
        adjacency,
        remap,
        count,
        stretch: stretch as f32,
    })
}

impl Mapping {
    pub(super) unsafe fn pack(&mut self, index: u32, sheet: Sheet) -> Hr<()> {
        let input = Input::read(
            &self.geom,
            &self.adjacency,
            Some(self.labels.clone()),
            index,
        )?;
        let sheet = sheet.quantized(input.format);
        let mut progress = Progress {
            cb: Callback {
                address: 0,
                context: std::ptr::null_mut(),
            },
            frequency: 1.,
            last: 0.,
        };
        let (scale, placements) = sheet.fit(&input.bounds, &mut progress)?;
        let result = sheet.project(&self.geom, &input, scale, &placements)?;
        let stride = self.geom.layout.stride;
        let size = input.format.bytes();
        for (row, uv) in self.geom.vertices.chunks_exact_mut(stride).zip(result) {
            row[input.offset..input.offset + size]
                .copy_from_slice(&input.format.encode(uv)?[..size]);
        }
        Ok(())
    }
}
