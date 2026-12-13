// SPDX-License-Identifier: LGPL-2.1-or-later
// ABI and D3DXMESHSIMP flags from Wine 12.0-rc2 include/d3dx9mesh.h,
// Copyright (C) 2009 David Adam, 2010 Tony Wasserka. See LICENSE-LGPL-2.1.
//! Endpoint-constrained quadric mesh simplification. Wine declares the
//! entry point without an implementation. Defaults and the desired minimum
//! follow <https://learn.microsoft.com/windows/win32/direct3d9/d3dxsimplifymesh>.
//! The SDK specifies the error weights but does not prescribe collapse order.
//! Selecting existing endpoints preserves whole declared records, including
//! packed attributes and skin indices that cannot be freely interpolated.

mod progressive;
use super::checked_range;
use super::image::D3DXERR_INVALIDDATA;
use super::mesh::{Layout, TYPE_SIZE};
use super::mesh_cpu::{reserve, validate_topology, Mesh};
use super::mesh_object::{unpack, MAX_BUFFER};
use super::mesh_parts::{device, Geometry};
use super::{D3DERR_INVALIDCALL, D3DVERTEXELEMENT9 as Element};
use crate::types::{E_OUTOFMEMORY, HRESULT, S_OK};
pub use progressive::{D3DXCreatePMeshFromStream, D3DXCreateSPMesh, D3DXGeneratePMesh};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

type Object = *mut c_void;
type Hr<T = ()> = Result<T, HRESULT>;
type Point = [f64; 3];
type Triangle = [u32; 3];
type Weights = [f32; 15]; // Position, Boundary, Normal, colors, Tex[8], Tangent, Binormal.
const VERTEX: u32 = 1;
const FACE: u32 = 2;
const BOUNDARY: u32 = u32::MAX;
const DEFAULT: Weights = [1., 1., 1., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0.];

fn filled<T: Clone>(n: usize, value: T) -> Hr<Vec<T>> {
    let mut data = reserve(n)?;
    data.resize(n, value);
    Ok(data)
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn normal([a, b, c]: [Point; 3]) -> Point {
    cross(sub(b, a), sub(c, a))
}
fn unit(v: Point) -> Hr<Point> {
    let length = dot(v, v).sqrt();
    if length == 0.0 {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(v.map(|x| x / length))
}

// Symmetric 4x4 matrix. A plane contributes the squared distance from
// [x,y,z,1] to it. Quadrics of removed endpoints move to their survivor.
#[derive(Clone, Copy, Default)]
struct Quadric([f64; 10]);

impl Quadric {
    fn add_plane(&mut self, n: Point, p: Point, weight: f64) {
        let coeff = [n[0], n[1], n[2], -dot(n, p)];
        let mut k = 0;
        for i in 0..4 {
            for j in i..4 {
                self.0[k] += weight * coeff[i] * coeff[j];
                k += 1;
            }
        }
    }
    fn error(self, p: Point) -> f64 {
        let [x, y, z] = p;
        let [xx, xy, xz, xw, yy, yz, yw, zz, zw, ww] = self.0;
        let diagonal = xx * x * x + yy * y * y + zz * z * z + ww;
        let off = x * (xy * y + xz * z + xw) + y * (yz * z + yw) + z * zw;
        (diagonal + 2.0 * off).max(0.0)
    }
    fn merge(&mut self, other: Self) {
        for (x, v) in self.0.iter_mut().zip(other.0) {
            *x += v;
        }
    }
}

#[derive(Clone, Copy)]
struct Vertex {
    position: Point,
    quadric: Quadric,
    priority: f64,
    pinned: bool,
    boundary: bool,
}

fn field(record: &[u8], element: Element) -> Hr<[f32; 4]> {
    let start = element.offset as usize;
    let end = start + TYPE_SIZE[element.elem_type as usize] as usize;
    unpack(element.elem_type, &record[start..end])
}

struct Channels {
    position: Element,
    attributes: Vec<(Element, f64)>,
}

impl Channels {
    fn new(layout: &Layout, weights: Weights) -> Hr<Self> {
        if weights.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut attributes = reserve(layout.count)?;
        let mut position = None;
        for &e in layout.attributes() {
            if e.method != 0 {
                return Err(D3DERR_INVALIDCALL);
            }
            // D3DDECLUSAGE_POSITION0, NORMAL, COLOR0/1, TEXCOORD,
            // TANGENT and BINORMAL correspond to the SDK weight fields.
            let index = match (e.usage, e.usage_index) {
                (0, 0) => {
                    if position.replace(e).is_some()
                        || matches!(e.elem_type, 0 | 1 | 6 | 9 | 11 | 15)
                    {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    continue;
                }
                (3, 0) => 2,
                (10, i @ 0..=1) => 3 + i as usize,
                (5, i @ 0..=7) => 5 + i as usize,
                (6, 0) => 13,
                (7, 0) => 14,
                _ => continue,
            };
            if weights[index] != 0.0 {
                attributes.push((e, f64::from(weights[index])));
            }
        }
        let position = position.ok_or_else(|| {
            log::warn!("D3DXSimplifyMesh requires a three-component POSITION0");
            D3DERR_INVALIDCALL
        })?;
        Ok(Self {
            position,
            attributes,
        })
    }

    fn difference(&self, a: &[u8], b: &[u8]) -> Hr<f64> {
        let mut sum = 0.;
        for &(element, weight) in &self.attributes {
            let av = field(a, element)?;
            let bv = field(b, element)?;
            for (x, y) in av.into_iter().zip(bv) {
                let delta = f64::from(x) - f64::from(y);
                sum += weight * delta * delta;
            }
        }
        if !sum.is_finite() {
            return Err(D3DXERR_INVALIDDATA);
        }
        Ok(sum)
    }
}

fn points(vertices: &[Vertex], face: Triangle) -> [Point; 3] {
    face.map(|i| vertices[i as usize].position)
}

fn initial_vertices(
    mesh: &Geometry,
    adjacency: &[Triangle],
    weights: Weights,
    priorities: &[f32],
    channels: &Channels,
) -> Hr<Vec<Vertex>> {
    let mut vertices = reserve(priorities.len())?;
    for (record, &priority) in mesh
        .vertices
        .chunks_exact(mesh.layout.stride)
        .zip(priorities)
    {
        if !priority.is_finite() || priority < 0.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let [x, y, z, _] = field(record, channels.position)?;
        let position = [x, y, z].map(f64::from);
        if !position.iter().all(|p| p.is_finite()) {
            return Err(D3DXERR_INVALIDDATA);
        }
        vertices.push(Vertex {
            position,
            quadric: Quadric::default(),
            priority: priority as f64,
            pinned: false,
            boundary: false,
        });
    }
    for (id, &face) in mesh.faces.iter().enumerate() {
        let positions = points(&vertices, face);
        let n = unit(normal(positions))?;
        for edge in 0..3 {
            let next = (edge + 1) % 3;
            let (a, b) = (face[edge] as usize, face[next] as usize);
            let v = &mut vertices[a];
            v.quadric
                .add_plane(n, positions[0], f64::from(weights[0]) * v.priority);
            let other = adjacency[id][edge];
            if other == BOUNDARY {
                // Penalize leaving the line of an exposed edge, even when
                // both endpoints belong to a flat surface.
                let side = unit(cross(n, sub(positions[next], positions[edge])))?;
                for i in [a, b] {
                    let v = &mut vertices[i];
                    v.quadric
                        .add_plane(side, positions[edge], f64::from(weights[1]) * v.priority);
                }
                continue;
            }
            let other = other as usize;
            let reverse = adjacency[other]
                .iter()
                .position(|&f| f == id as u32)
                .ok_or(D3DXERR_INVALIDDATA)?;
            let right = mesh.faces[other];
            if right[reverse] != face[next]
                || right[(reverse + 1) % 3] != face[edge]
                || mesh.attributes[id] != mesh.attributes[other]
            {
                // Different physical vertices on the same logical edge
                // define a seam. Keep both sides in place, without welding.
                vertices[a].pinned = true;
                vertices[b].pinned = true;
            }
        }
    }
    Ok(vertices)
}

#[derive(Clone, Copy)]
struct Candidate {
    from: u32,
    to: u32,
    opposite: [u32; 2],
    error: f64,
    length: f64,
}

impl Candidate {
    fn boundary(self) -> bool {
        self.opposite[1] == BOUNDARY
    }
    fn removed(self) -> usize {
        if self.boundary() {
            1
        } else {
            2
        }
    }
}

fn edge_key(&[a, b, _]: &Triangle) -> [u32; 2] {
    [a.min(b), a.max(b)]
}

fn candidates(
    mesh: &Geometry,
    vertices: &mut [Vertex],
    channels: &Channels,
    position_weight: f32,
) -> Hr<Vec<Candidate>> {
    let mut sides = reserve(mesh.faces.len() * 3)?;
    for &[a, b, c] in &mesh.faces {
        sides.extend([[a, b, c], [b, c, a], [c, a, b]]);
    }
    sides.sort_unstable_by_key(edge_key);
    for v in vertices.iter_mut() {
        v.boundary = false;
    }
    let groups = || sides.chunk_by(|a, b| edge_key(a) == edge_key(b));
    for g in groups() {
        match g {
            &[[a, b, _]] => {
                vertices[a as usize].boundary = true;
                vertices[b as usize].boundary = true;
            }
            &[left, right] if left[0] == right[1] && left[2] != right[2] => {}
            _ => return Err(D3DXERR_INVALIDDATA),
        }
    }
    let record = |id: u32| {
        let offset = id as usize * mesh.layout.stride;
        &mesh.vertices[offset..offset + mesh.layout.stride]
    };
    let mut work = reserve(sides.len() * 2)?;
    for g in groups() {
        let [a, b, c] = g[0];
        let opposite = [c, g.get(1).map_or(BOUNDARY, |e| e[2])];
        let attr = channels.difference(record(a), record(b))?;
        for (from, to) in [(a, b), (b, a)] {
            let src = vertices[from as usize];
            let dst = vertices[to as usize];
            if src.pinned || (src.boundary && g.len() != 1) {
                continue;
            }
            let delta = sub(src.position, dst.position);
            work.push(Candidate {
                from,
                to,
                opposite,
                error: src.quadric.error(dst.position) + src.priority * attr,
                length: src.priority * f64::from(position_weight) * dot(delta, delta),
            });
        }
    }
    work.sort_unstable_by(|a, b| {
        a.error
            .total_cmp(&b.error)
            .then(a.length.total_cmp(&b.length))
            .then(a.from.cmp(&b.from))
            .then(a.to.cmp(&b.to))
    });
    Ok(work)
}

// Flat incidence lists avoid an allocation for each vertex. Indexing a
// candidate touches only its endpoints' triangle fans.
struct Incidence {
    offsets: Vec<usize>,
    faces: Vec<u32>,
    visited: Vec<u32>,
}

impl Incidence {
    fn new(faces: &[Triangle], vertices: usize) -> Hr<Self> {
        let mut offsets = filled(vertices + 1, 0usize)?;
        for &v in faces.iter().flatten() {
            offsets[v as usize] += 1;
        }
        for i in 1..offsets.len() {
            offsets[i] += offsets[i - 1];
        }
        let mut ids = filled(faces.len() * 3, 0u32)?;
        for (i, face) in faces.iter().enumerate() {
            for &v in face {
                let end = &mut offsets[v as usize];
                *end -= 1;
                ids[*end] = i as u32;
            }
        }
        Ok(Self {
            offsets,
            faces: ids,
            visited: filled(vertices, 0)?,
        })
    }

    fn incident(&self, v: u32) -> &[u32] {
        let i = v as usize;
        &self.faces[self.offsets[i]..self.offsets[i + 1]]
    }

    fn legal(
        &mut self,
        c: Candidate,
        tag: u32,
        mesh: &Geometry,
        vertices: &[Vertex],
        budget: &mut usize,
    ) -> Hr<bool> {
        let incident = self.incident(c.from).len() + self.incident(c.to).len();
        *budget = budget.checked_sub(incident).ok_or(E_OUTOFMEMORY)?;
        if incident == 2 * c.removed() {
            return Ok(false);
        }
        for &v in &c.opposite {
            if v != BOUNDARY && self.incident(v).len() == 1 {
                return Ok(false);
            }
        }
        let mut opposite_face = false;
        let start = self.offsets[c.from as usize];
        let end = self.offsets[c.from as usize + 1];
        for &id in &self.faces[start..end] {
            let face = mesh.faces[id as usize];
            if face.contains(&c.to) {
                continue;
            }
            // Every remaining face in the removed vertex's fan retains
            // positive area and its previous orientation.
            let before = normal(points(vertices, face));
            let after = normal(points(
                vertices,
                face.map(|i| if i == c.from { c.to } else { i }),
            ));
            if dot(before, after) <= 0.0 {
                return Ok(false);
            }
            opposite_face |= c.opposite.iter().all(|v| face.contains(v));
            for i in face {
                self.visited[i as usize] = tag;
            }
        }
        // The one-rings may intersect only at the opposite vertices of
        // the removed triangles. Also forbid a shared opposite edge: on
        // a tetrahedron that would leave two copies of one triangle.
        for &id in self.incident(c.to) {
            let face = mesh.faces[id as usize];
            if face.contains(&c.from) {
                continue;
            }
            if opposite_face && c.opposite.iter().all(|v| face.contains(v)) {
                return Ok(false);
            }
            for i in face {
                if self.visited[i as usize] == tag && !c.opposite.contains(&i) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

// A successful contraction can be played in reverse for a progressive mesh.
#[derive(Clone, Copy)]
struct Collapse {
    from: u32,
    to: u32,
    error: f32,
    faces: u32,
}

// Select independent edge collapses in error order. After touching an
// endpoint, no other candidate may rely on a fan changed by this collapse
// until the next round has rebuilt the incidence lists.
fn reduce(
    mesh: &mut Geometry,
    vertices: &mut [Vertex],
    channels: &Channels,
    weights: Weights,
    target: usize,
    mode: u32,
    mut history: Option<&mut Vec<Collapse>>,
) -> Hr<()> {
    let mut budget = 128usize * 1024 * 1024;
    let mut alive = filled(vertices.len(), false)?;
    for &i in mesh.faces.iter().flatten() {
        alive[i as usize] = true;
    }
    let mut nv = alive.iter().filter(|&&v| v).count();
    loop {
        let current = if mode == FACE { mesh.faces.len() } else { nv };
        if current <= target {
            break;
        }
        budget = budget
            .checked_sub(mesh.faces.len() * 3 + vertices.len())
            .ok_or(E_OUTOFMEMORY)?;
        let mut incidence = Incidence::new(&mesh.faces, vertices.len())?;
        let work = candidates(mesh, vertices, channels, weights[0])?;
        let mut blocked = filled(vertices.len(), false)?;
        let mut mapping = reserve(vertices.len())?;
        mapping.extend(0..vertices.len() as u32);
        let mut remaining = current - target;
        let mut deleted = 0;
        for (index, c) in work.into_iter().enumerate() {
            let (from, to) = (c.from as usize, c.to as usize);
            let cost = if mode == FACE { c.removed() } else { 1 };
            if blocked[from] || blocked[to] || cost > remaining {
                continue;
            }
            if !incidence.legal(c, index as u32 + 1, mesh, vertices, &mut budget)? {
                continue;
            }
            for &face in incidence.incident(c.from) {
                for i in mesh.faces[face as usize] {
                    blocked[i as usize] = true;
                }
            }
            mapping[from] = c.to;
            let src = vertices[from];
            vertices[to].quadric.merge(src.quadric);
            vertices[to].priority += src.priority;
            nv -= 1;
            deleted += c.removed();
            if let Some(history) = history.as_mut() {
                history.push(Collapse {
                    from: c.from,
                    to: c.to,
                    error: c.error.sqrt().min(f32::MAX as f64) as f32,
                    faces: (mesh.faces.len() - deleted) as u32,
                });
            }
            remaining -= cost;
            if remaining == 0 {
                break;
            }
        }
        if deleted == 0 {
            break;
        }
        let mut write = 0;
        for i in 0..mesh.faces.len() {
            let [a, b, c] = mesh.faces[i].map(|v| mapping[v as usize]);
            if a == b || b == c || c == a {
                continue;
            }
            mesh.faces[write] = [a, b, c];
            mesh.attributes[write] = mesh.attributes[i];
            write += 1;
        }
        if write + deleted != mesh.faces.len() || write == 0 {
            return Err(D3DXERR_INVALIDDATA);
        }
        mesh.faces.truncate(write);
        mesh.attributes.truncate(write);
    }
    // A desired minimum is not a promise to destroy components, reverse
    // winding or leave a non-manifold mesh to hit an exact count.
    alive.fill(false);
    for &i in mesh.faces.iter().flatten() {
        alive[i as usize] = true;
    }
    let mut keep = if mode == VERTEX {
        target.saturating_sub(nv)
    } else {
        0
    };
    let mut mapping = reserve(vertices.len())?;
    let stride = mesh.layout.stride;
    let mut write = 0;
    for (id, used) in alive.into_iter().enumerate() {
        if !used && keep == 0 {
            mapping.push(BOUNDARY);
            continue;
        }
        if !used {
            keep -= 1;
        }
        mapping.push(write as u32);
        if id != write {
            mesh.vertices
                .copy_within(id * stride..(id + 1) * stride, write * stride);
        }
        write += 1;
    }
    mesh.vertices.truncate(write * stride);
    for i in mesh.faces.iter_mut().flatten() {
        *i = mapping[*i as usize];
    }
    Ok(())
}

// Bound the combined worst-case allocations, including six directed
// candidates and three side records per triangle in the same round.
fn workspace(nv: usize, nf: usize) -> Hr<()> {
    let per_vertex = size_of::<Vertex>() + 32;
    let per_face = 6 * size_of::<Candidate>() + 5 * size_of::<Triangle>();
    let bytes = nv
        .checked_mul(per_vertex)
        .and_then(|n| nf.checked_mul(per_face)?.checked_add(n))
        .ok_or(E_OUTOFMEMORY)?;
    if bytes > MAX_BUFFER {
        log::warn!("D3DXSimplifyMesh workspace exceeds the CPU mesh limit ({bytes} bytes)");
        return Err(E_OUTOFMEMORY);
    }
    Ok(())
}

fn simplify(
    mesh: &mut Geometry,
    adjacency: &[Triangle],
    weights: Weights,
    priorities: &[f32],
    minimum: u32,
    mode: u32,
) -> Hr<()> {
    simplify_record(mesh, adjacency, weights, priorities, minimum, mode, None)
}

fn simplify_record(
    mesh: &mut Geometry,
    adjacency: &[Triangle],
    weights: Weights,
    priorities: &[f32],
    minimum: u32,
    mode: u32,
    history: Option<&mut Vec<Collapse>>,
) -> Hr<()> {
    let nv = mesh.vertices.len() / mesh.layout.stride;
    let nf = mesh.faces.len();
    if !matches!(mode, VERTEX | FACE) || adjacency.len() != nf || priorities.len() != nv {
        return Err(D3DERR_INVALIDCALL);
    }
    workspace(nv, nf)?;
    let sentinel = if mesh.options & 1 != 0 {
        u32::MAX
    } else {
        u16::MAX as u32
    };
    if let Some((face, reason)) = validate_topology(&mesh.faces, adjacency, nv as u32, sentinel)? {
        log::warn!("D3DXSimplifyMesh rejected face {face} with {reason}");
        return Err(D3DXERR_INVALIDDATA);
    }
    let channels = Channels::new(&mesh.layout, weights)?;
    let mut vertices = initial_vertices(mesh, adjacency, weights, priorities, &channels)?;
    let current = if mode == FACE { nf } else { nv };
    if minimum as usize >= current {
        return Ok(());
    }
    let target = (minimum as usize).max(if mode == FACE { 1 } else { 3 });
    reduce(
        mesh,
        &mut vertices,
        &channels,
        weights,
        target,
        mode,
        history,
    )
}

unsafe fn read_array<T: Copy>(src: *const T, n: usize) -> Hr<Vec<T>> {
    checked_range(src, n, false)?;
    let mut values = reserve(n)?;
    for i in 0..n {
        values.push(src.add(i).read_unaligned());
    }
    Ok(values)
}

unsafe fn generate(
    source: Object,
    adjacency: *const u32,
    attributes: *const Weights,
    priorities: *const f32,
    minimum: u32,
    mode: u32,
    out: *mut Object,
) -> Hr<()> {
    checked_range(out, 1, true)?;
    out.write_unaligned(null_mut());
    if !matches!(mode, VERTEX | FACE) || source.is_null() || adjacency.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    let weights = if attributes.is_null() {
        DEFAULT
    } else {
        checked_range(attributes, 1, false)?;
        attributes.read_unaligned()
    };
    let mesh = Mesh(source);
    let mut geometry = Geometry::read(mesh)?;
    let nv = geometry.vertices.len() / geometry.layout.stride;
    let nf = geometry.faces.len();
    workspace(nv, nf)?;
    let neighbors = read_array(adjacency.cast::<Triangle>(), nf)?;
    let priority = if priorities.is_null() {
        filled(nv, 1.0)?
    } else {
        read_array(priorities, nv)?
    };
    simplify(&mut geometry, &neighbors, weights, &priority, minimum, mode)?;
    let device = device(mesh)?;
    let result = geometry.create(device.ptr(), geometry.options)?;
    checked_range(out, 1, true)?;
    out.write_unaligned(result.into_raw());
    Ok(())
}

pub unsafe extern "win64" fn D3DXSimplifyMesh(
    source: Object,
    adjacency: *const u32,
    attributes: *const [f32; 15],
    priorities: *const f32,
    minimum: u32,
    mode: u32,
    out: *mut Object,
) -> HRESULT {
    generate(
        source, adjacency, attributes, priorities, minimum, mode, out,
    )
    .err()
    .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::adjacency::by_index;
    use super::super::mesh_object::{tests::TestDevice, Interface};
    use super::*;
    use crate::types::E_FAIL;
    use std::ptr::null;

    const ADJ: [Triangle; 2] = [[BOUNDARY, 1, BOUNDARY], [0, BOUNDARY, BOUNDARY]];

    pub(super) fn grid(side: u32) -> Geometry {
        let layout = unsafe { Layout::from_fvf(0x152).unwrap() };
        let mut vertices = vec![];
        let mut faces = vec![];
        for y in 0..side {
            for x in 0..side {
                let i = y * side + x;
                for value in [x as f32, y as f32, 0., 0., 0., 1.] {
                    vertices.extend_from_slice(&value.to_le_bytes());
                }
                vertices.extend_from_slice(&(0xff00_0000 | i).to_le_bytes());
                for value in [x as f32, y as f32] {
                    vertices.extend_from_slice(&value.to_le_bytes());
                }
                if x + 1 < side && y + 1 < side {
                    faces.extend([[i, i + 1, i + side], [i + side, i + 1, i + side + 1]]);
                }
            }
        }
        assert_eq!(layout.stride, 36);
        Geometry {
            layout,
            vertices,
            attributes: vec![7; faces.len()],
            faces,
            options: 0x110,
        }
    }

    fn origins(g: &Geometry) -> Vec<u32> {
        g.vertices
            .chunks_exact(g.layout.stride)
            .map(|v| u32::from_le_bytes(v[24..28].try_into().unwrap()) & 0xff_ffff)
            .collect()
    }

    pub(super) fn neighbors(g: &Geometry) -> Vec<Triangle> {
        by_index(g.vertices.len() / g.layout.stride, &g.faces)
            .unwrap()
            .chunks_exact(3)
            .map(|t| t.try_into().unwrap())
            .collect()
    }

    #[test]
    fn output_is_an_independent_mesh_with_attributes_and_unmodified_vertices() {
        unsafe {
            let mut dev = TestDevice::new();
            let original = grid(2);
            let input = original.create(dev.ptr(), 0x111).unwrap();
            let mut links = [0xccu8; 26];
            links
                .as_mut_ptr()
                .add(1)
                .cast::<[Triangle; 2]>()
                .write_unaligned(ADJ);
            let mut bytes = [0xcdu8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<Object>();
            for (minimum, mode, nf, nv) in [
                (1, FACE, 1, 3),
                (3, VERTEX, 1, 3),
                (2, FACE, 2, 4),
                (9, VERTEX, 2, 4),
            ] {
                assert_eq!(
                    D3DXSimplifyMesh(
                        input.ptr(),
                        links.as_ptr().add(1).cast(),
                        null(),
                        null(),
                        minimum,
                        mode,
                        out
                    ),
                    S_OK
                );
                assert_eq!((bytes[0], bytes[9]), (0xcd, 0xcd));
                let result = Interface::adopt(out.read_unaligned()).unwrap();
                assert_ne!(result.ptr(), input.ptr());
                let reduced = Geometry::read(Mesh(result.ptr())).unwrap();
                assert_eq!(reduced.faces.len(), nf);
                assert_eq!(reduced.vertices.len(), nv * 36);
                assert_eq!(reduced.attributes, vec![7; nf]);
                assert_eq!(reduced.options & 1, 1);
                let ids = origins(&reduced);
                assert_eq!(
                    ids,
                    if nf == 1 {
                        vec![1, 2, 3]
                    } else {
                        vec![0, 1, 2, 3]
                    }
                );
                for (record, &id) in reduced.vertices.chunks_exact(36).zip(&ids) {
                    let i = id as usize * 36;
                    assert_eq!(record, &original.vertices[i..i + 36]);
                }
            }
            let check = Geometry::read(Mesh(input.ptr())).unwrap();
            assert_eq!(check.faces, original.faces);
            assert_eq!(check.vertices, original.vertices);
            assert_eq!((dev.refs(), dev.live.get()), (2, 3));
            drop(input);
            assert_eq!((dev.refs(), dev.live.get()), (1, 0));
        }
    }

    #[test]
    fn vertex_priorities_and_declaration_weights_change_collapse_cost() {
        let mut mesh = grid(2);
        simplify(&mut mesh, &ADJ, DEFAULT, &[9., 1., 1., 9.], 3, VERTEX).unwrap();
        assert_eq!(origins(&mesh), [0, 2, 3]);

        let mut mesh = grid(2);
        let mut weights = [0.; 15];
        weights[5] = 3.0;
        let last = 3 * 36 + 28;
        mesh.vertices[last..last + 4].copy_from_slice(&0.0f32.to_le_bytes());
        simplify(&mut mesh, &ADJ, weights, &[1.; 4], 1, FACE).unwrap();
        assert_eq!(origins(&mesh), [0, 1, 3]);
        assert_eq!(mesh.faces, [[0, 1, 2]]);

        let mut mesh = grid(2);
        let mut weights = DEFAULT;
        weights[2] = 4.0;
        weights[3] = 2.0;
        mesh.vertices[12..16].copy_from_slice(&1.0f32.to_le_bytes());
        let channels = Channels::new(&mesh.layout, weights).unwrap();
        let cost = channels
            .difference(&mesh.vertices[..36], &mesh.vertices[36..72])
            .unwrap();
        assert!((cost - (4.0 + 2.0 / (255.0 * 255.0))).abs() < 1e-9);
    }

    #[test]
    fn tetrahedron_and_split_seams_keep_their_topological_minimum() {
        let mut tetra = grid(2);
        tetra.vertices[3 * 36 + 8..3 * 36 + 12].copy_from_slice(&1.0f32.to_le_bytes());
        tetra.faces = vec![[0, 1, 2], [0, 3, 1], [1, 3, 2], [2, 3, 0]];
        tetra.attributes = vec![2; 4];
        let adj = neighbors(&tetra);
        simplify(&mut tetra, &adj, DEFAULT, &[1.; 4], 1, FACE).unwrap();
        assert_eq!(tetra.faces.len(), 4);
        assert_eq!(origins(&tetra), [0, 1, 2, 3]);

        let mut seam = grid(2);
        seam.vertices.extend_from_within(36..108);
        seam.faces[1] = [5, 4, 3];
        let channels = Channels::new(&seam.layout, DEFAULT).unwrap();
        let verts = initial_vertices(&seam, &ADJ, DEFAULT, &[1.; 6], &channels).unwrap();
        assert!(verts[1].pinned && verts[2].pinned && verts[4].pinned && verts[5].pinned);
        simplify(&mut seam, &ADJ, DEFAULT, &[1.; 6], 0, VERTEX).unwrap();
        assert_eq!(seam.faces.len(), 2);
        assert_eq!(origins(&seam), [0, 1, 2, 3, 1, 2]);
    }

    #[test]
    fn rounds_preserve_winding_connectivity_and_minima_on_a_grid() {
        for (mode, target) in [(FACE, 250), (VERTEX, 75)] {
            let mut mesh = grid(17);
            let adj = neighbors(&mesh);
            simplify(&mut mesh, &adj, DEFAULT, &[1.; 289], target, mode).unwrap();
            let nv = mesh.vertices.len() / 36;
            assert_eq!(
                if mode == FACE { mesh.faces.len() } else { nv },
                target as usize
            );
            let result = neighbors(&mesh);
            assert_eq!(
                validate_topology(&mesh.faces, &result, nv as u32, u16::MAX as u32).unwrap(),
                None
            );
            let ids = origins(&mesh);
            for &face in &mesh.faces {
                let tri = face.map(|i| {
                    let raw = ids[i as usize];
                    [f64::from(raw % 17), f64::from(raw / 17), 0.]
                });
                assert!(normal(tri)[2] > 0.);
            }
        }
    }

    #[test]
    fn unused_vertices_are_removed_before_any_visible_edge() {
        let mut mesh = grid(2);
        mesh.vertices.extend_from_within(0..72);
        simplify(&mut mesh, &ADJ, DEFAULT, &[1.; 6], 5, VERTEX).unwrap();
        assert_eq!(origins(&mesh), [0, 1, 2, 3, 0]);
        assert_eq!(mesh.faces, [[0, 1, 2], [2, 1, 3]]);
    }

    #[test]
    fn rejects_bad_neighbors_weights_and_flags_and_balances_failed_device_calls() {
        unsafe {
            let mut dev = TestDevice::new();
            let input = grid(2).create(dev.ptr(), 0x110).unwrap();
            let mut out = std::ptr::dangling_mut::<c_void>();
            let mut call = |a: *const u32, w: *const Weights, p: *const f32, mode| {
                let hr = D3DXSimplifyMesh(input.ptr(), a, w, p, 1, mode, &mut out);
                assert!(out.is_null());
                hr
            };
            let adj = ADJ.as_ptr().cast();
            for invalid in [0, 3, 4, u32::MAX] {
                assert_eq!(call(adj, null(), null(), invalid), D3DERR_INVALIDCALL);
            }
            assert_eq!(call(null(), null(), null(), FACE), D3DERR_INVALIDCALL);
            let mut broken = ADJ;
            broken[1][0] = BOUNDARY;
            assert_eq!(
                call(broken.as_ptr().cast(), null(), null(), FACE),
                D3DXERR_INVALIDDATA
            );
            for bad in [-1., f32::NAN, f32::INFINITY] {
                let mut attrs = DEFAULT;
                attrs[14] = bad;
                assert_eq!(call(adj, &attrs, null(), FACE), D3DERR_INVALIDCALL);
                assert_eq!(
                    call(adj, null(), [0., 0., 0., bad].as_ptr(), FACE),
                    D3DERR_INVALIDCALL
                );
            }
            for slot in [11, 12, 26, 27, 86] {
                dev.fail.set(slot);
                assert_eq!(call(adj, null(), null(), VERTEX), E_FAIL);
                assert_eq!((dev.refs(), dev.live.get()), (2, 3));
            }
            dev.fail.set(0);
            assert_eq!(
                D3DXSimplifyMesh(input.ptr(), adj, null(), null(), 1, FACE, null_mut()),
                D3DERR_INVALIDCALL
            );
            drop(input);
            assert_eq!((dev.refs(), dev.live.get()), (1, 0));
            assert_eq!(workspace(usize::MAX, 1), Err(E_OUTOFMEMORY));
        }
    }
}
