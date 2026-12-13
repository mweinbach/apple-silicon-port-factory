// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{mesh.c,tests/mesh.c} and
// include/d3dx9mesh.h. Copyright (C) 2005 Henri Verbeet, 2006 Ivan Gyurdiev,
// 2008-2009 David Adam, 2008 Luis Busquets, 2009 Henri Verbeet for CodeWeavers,
// 2010 Tony Wasserka, 2011 Dylan Smith, 2011 Michael Mc Donnell,
// 2013 Christian Costa. See LICENSE-LGPL-2.1.
//! D3DX9 tangent frames for indexed triangles. Wine implements only normal
//! generation here. The texture derivatives, thresholds and wrapper mappings
//! follow Microsoft Learn, D3DXComputeTangent[Frame[Ex]] and D3DXTANGENT.
//! Changes are staged until all vertices and edges have been validated.

use super::image::{D3DXERR_INVALIDDATA, D3DX_DEFAULT};
use super::math::float_16_to_32;
use super::mesh::{END, TYPE_SIZE};
use super::mesh_cpu::{
    compute_normals, read_triangles, representative, reserve, Mesh, BASE_LOCK_INDEX,
    BASE_LOCK_VERTEX,
};
use super::mesh_object::{D3DXCreateMesh, Interface, MAX_BUFFER};
use super::{blob, checked_method, checked_range, D3DERR_INVALIDCALL};
use crate::misc::d3d9::D3DVERTEXELEMENT9 as Element;
use crate::types::{E_OUTOFMEMORY, HRESULT, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null, null_mut};

type Hr<T> = Result<T, HRESULT>;
const WRAP_U: u32 = 1;
const WRAP_V: u32 = 2;
const NO_NORMALIZE: u32 = 4;
const NO_ORTHO: u32 = 8;
const FROM_V: u32 = 0x10;
const FROM_U: u32 = 0x20;
const AREA: u32 = 0x40;
const EQUAL: u32 = 0x80;
const CW: u32 = 0x100;
const NORMALS: u32 = 0x200;
const IN_PLACE: u32 = 0x400;
const OPTIONS: u32 = WRAP_U
    | WRAP_V
    | NO_NORMALIZE
    | NO_ORTHO
    | FROM_V
    | FROM_U
    | AREA
    | EQUAL
    | CW
    | NORMALS
    | IN_PLACE;

const POSITION: u32 = 0;
const NORMAL: u32 = 3;
const TEXCOORD: u32 = 5;
const TANGENT: u32 = 6;
const BINORMAL: u32 = 7;
const SHARE_VB: u32 = 0x1000;

type Semantic = (u32, u32);
const OMIT: Semantic = (D3DX_DEFAULT, 0);

#[derive(Clone, Copy)]
struct Request {
    texture: Semantic,
    // The order of these three slots is U, V, normal throughout the module.
    outputs: [Semantic; 3],
    options: u32,
    partial_edge: f64,
    singular_point: f64,
    normal_edge: f64,
}

impl Request {
    fn validate(&self) -> Hr<()> {
        if self.options & !OPTIONS != 0
            || (self.options & (NO_ORTHO | FROM_U | FROM_V)).count_ones() > 1
            || (self.options & (AREA | EQUAL)).count_ones() > 1
            || ![self.partial_edge, self.singular_point, self.normal_edge]
                .into_iter()
                .all(f64::is_finite)
            || self.outputs.iter().all(|&(usage, _)| usage == D3DX_DEFAULT)
            || (self.texture.0 == D3DX_DEFAULT && (self.partials() || self.options & NORMALS == 0))
        {
            return Err(D3DERR_INVALIDCALL);
        }
        for (usage, index) in self.outputs.into_iter().chain([self.texture]) {
            if usage != D3DX_DEFAULT && (usage > 13 || index > 15) {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        for (i, &semantic) in self.outputs.iter().enumerate() {
            if semantic.0 != D3DX_DEFAULT
                && (semantic == (POSITION, 0)
                    || semantic == self.texture
                    || self.outputs[..i].contains(&semantic))
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        Ok(())
    }

    fn partials(&self) -> bool {
        self.outputs[0].0 != D3DX_DEFAULT || self.outputs[1].0 != D3DX_DEFAULT
    }

    fn test_edges(&self) -> bool {
        self.normal_edge > -1. || (self.partials() && self.partial_edge >= -1.)
    }
}

type Declaration = [Element; 65];
type OutputSlots = [Option<Element>; 3];
type OutputFrame = [[f32; 3]; 3];

fn find(declaration: &Declaration, semantic: Semantic) -> Option<Element> {
    declaration
        .iter()
        .take_while(|e| e.stream != 0xff)
        .copied()
        .find(|e| (e.usage as u32, e.usage_index as u32) == semantic)
}

fn check_declaration(declaration: &Declaration, stride: usize) -> Hr<()> {
    for (i, element) in declaration
        .iter()
        .take_while(|e| e.stream != 0xff)
        .enumerate()
    {
        let size = *TYPE_SIZE
            .get(element.elem_type as usize)
            .ok_or(D3DERR_INVALIDCALL)? as usize;
        let offset = element.offset as usize;
        if element.stream != 0
            || element.method != 0
            || offset + size > stride
            || declaration[..i].iter().any(|other| {
                let start = other.offset as usize;
                (other.usage, other.usage_index) == (element.usage, element.usage_index)
                    || (offset < start + TYPE_SIZE[other.elem_type as usize] as usize
                        && start < offset + size)
            })
        {
            return Err(D3DERR_INVALIDCALL);
        }
    }
    Ok(())
}

fn output_slots(declaration: &Declaration, request: &Request) -> Hr<OutputSlots> {
    let mut slots = [None; 3];
    for (slot, semantic) in slots.iter_mut().zip(request.outputs) {
        if semantic.0 != D3DX_DEFAULT {
            let element = find(declaration, semantic)
                .filter(|e| matches!(e.elem_type, 2 | 3))
                .ok_or(D3DERR_INVALIDCALL)?;
            *slot = Some(element);
        }
    }
    Ok(slots)
}

struct Input {
    declaration: Declaration,
    count: u32,
    faces: u32,
    options: u32,
    stride: usize,
    position: Element,
    texture: Option<Element>,
    normal: Option<Element>,
}

impl Input {
    unsafe fn read(mesh: Mesh, request: &Request) -> Hr<Self> {
        let declaration = mesh.declaration(false)?;
        let count = mesh.get(5)?;
        let faces = mesh.get(4)?;
        let options = mesh.get(9)?;
        let stride = mesh.get(8)? as usize;
        if count == 0 || faces == 0 || stride == 0 || count as usize * stride > u32::MAX as usize {
            return Err(D3DERR_INVALIDCALL);
        }
        // Bound the aggregate scratch space before allocating index,
        // adjacency, representative, frame and output mapping arrays.
        // At most one additional output per corner, including for a
        // singular point. Allow for group labels, sums and duplicate keys.
        let simple = !request.test_edges() && (!request.partials() || request.singular_point < 0.);
        let vertex_bytes = 2 * size_of::<OutputFrame>()
            + 8 * size_of::<u32>()
            + size_of::<Vector>()
            + size_of::<Sum>();
        let corner_bytes = if simple {
            // With all split thresholds disabled the groups are indexed
            // directly by source vertex or representative.
            2 * size_of::<u32>()
        } else {
            size_of::<Link>()
                + size_of::<Sum>()
                + size_of::<Vector>()
                + 2 * size_of::<OutputFrame>()
                + 24 * size_of::<u32>()
        };
        let face_bytes = 2 * size_of::<[u32; 3]>() + size_of::<Face>() + 3 * corner_bytes;
        if vertex_bytes * count as usize + face_bytes * faces as usize > MAX_BUFFER {
            return Err(E_OUTOFMEMORY);
        }
        check_declaration(&declaration, stride)?;
        let position = find(&declaration, (POSITION, 0))
            .filter(|e| e.elem_type <= 3)
            .ok_or(D3DERR_INVALIDCALL)?;
        let texture = if request.partials() {
            Some(
                find(&declaration, request.texture)
                    .filter(|e| matches!(e.elem_type, 1..=3 | 15 | 16))
                    .ok_or(D3DERR_INVALIDCALL)?,
            )
        } else {
            None
        };
        let normal = if request.options & NORMALS == 0 {
            let semantic = if request.outputs[2].0 == D3DX_DEFAULT {
                (NORMAL, 0)
            } else {
                request.outputs[2]
            };
            if request.outputs[..2].contains(&semantic) {
                return Err(D3DERR_INVALIDCALL);
            }
            Some(
                find(&declaration, semantic)
                    .filter(|e| matches!(e.elem_type, 2 | 3))
                    .ok_or(D3DERR_INVALIDCALL)?,
            )
        } else {
            None
        };
        Ok(Self {
            declaration,
            count,
            faces,
            options,
            stride,
            position,
            texture,
            normal,
        })
    }

    fn output_declaration(&self, request: &Request) -> Hr<Declaration> {
        let mut declaration = self.declaration;
        if request.options & IN_PLACE == 0 {
            let mut cursor = declaration
                .iter()
                .position(|e| e.stream == 0xff)
                .ok_or(D3DERR_INVALIDCALL)?;
            let mut offset = self.stride.next_multiple_of(4);
            for semantic in request.outputs {
                if semantic.0 == D3DX_DEFAULT || find(&declaration, semantic).is_some() {
                    continue;
                }
                if cursor + 1 >= declaration.len() || offset + 12 > u16::MAX as usize {
                    return Err(D3DERR_INVALIDCALL);
                }
                declaration[cursor] = Element {
                    stream: 0,
                    offset: offset as u16,
                    elem_type: 2,
                    method: 0,
                    usage: semantic.0 as u8,
                    usage_index: semantic.1 as u8,
                };
                cursor += 1;
                declaration[cursor] = END;
                offset += 12;
            }
        }
        output_slots(&declaration, request)?;
        Ok(declaration)
    }

    unsafe fn field<const N: usize>(
        &self,
        data: *const u8,
        index: u32,
        element: Element,
    ) -> Hr<[f64; N]> {
        let field = data.add(index as usize * self.stride + element.offset as usize);
        let mut result = [0.; N];
        let count = match element.elem_type {
            15 => 2,
            16 => 4,
            n => n as usize + 1,
        };
        for (i, dst) in result.iter_mut().take(count).enumerate() {
            let value = if element.elem_type >= 15 {
                float_16_to_32(field.cast::<u16>().add(i).read_unaligned())
            } else {
                field.cast::<f32>().add(i).read_unaligned()
            };
            if !value.is_finite() {
                crate::report_boundary_nan(
                    "D3DX tangent frame",
                    field as usize,
                    TYPE_SIZE[element.elem_type as usize] as usize,
                    "non-finite vertex",
                );
                return Err(D3DXERR_INVALIDDATA);
            }
            *dst = f64::from(value);
        }
        Ok(result)
    }
}

// Work in double precision. Even finite FLOAT positions can overflow a
// single-precision cross product before normalisation.
type Vector = [f64; 3];
fn add(a: Vector, b: Vector) -> Vector {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: Vector, b: Vector) -> Vector {
    std::array::from_fn(|i| a[i] - b[i])
}
fn scale(a: Vector, s: f64) -> Vector {
    a.map(|v| v * s)
}
fn dot(a: Vector, b: Vector) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: Vector, b: Vector) -> Vector {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn length(a: Vector) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: Vector) -> Vector {
    let len = length(a);
    if len > 0. {
        scale(a, 1. / len)
    } else {
        [0.; 3]
    }
}
fn project(v: Vector, n: Vector) -> Vector {
    unit(sub(v, scale(n, dot(v, n))))
}

// With the first vertex fixed, the other two need at most one tile of
// adjustment in each wrapped dimension. Compare whole triangle perimeters
// so all three edges agree on the choice of a vertex's texture coordinates.
fn uv_edges(uv: [[f64; 2]; 3], options: u32) -> Hr<[[f64; 2]; 2]> {
    let du = options & WRAP_U != 0;
    let dv = options & WRAP_V != 0;
    if uv.iter().any(|coord| {
        (du && !(0.0..=1.0).contains(&coord[0])) || (dv && !(0.0..=1.0).contains(&coord[1]))
    }) {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut best = std::array::from_fn(|j| [uv[j + 1][0] - uv[0][0], uv[j + 1][1] - uv[0][1]]);
    if !(du || dv) {
        return Ok(best);
    }
    let original = best;
    let offsets = [0., -1., 1.];
    let u = &offsets[..if du { 3 } else { 1 }];
    let v = &offsets[..if dv { 3 } else { 1 }];
    let mut shortest = f64::INFINITY;
    for &u1 in u {
        for &v1 in v {
            for &u2 in u {
                for &v2 in v {
                    let [a, b] = [original[0][0] + u1, original[0][1] + v1];
                    let [c, d] = [original[1][0] + u2, original[1][1] + v2];
                    let perimeter = a.hypot(b) + c.hypot(d) + (a - c).hypot(b - d);
                    if perimeter < shortest {
                        best = [[a, b], [c, d]];
                        shortest = perimeter;
                    }
                }
            }
        }
    }
    Ok(best)
}

fn derivatives(a: Vector, b: Vector, uv: [[f64; 2]; 2]) -> Hr<[Vector; 2]> {
    let [[s, t], [u, v]] = uv;
    let det = s * v - u * t;
    if det != 0. {
        return Ok([
            scale(sub(scale(a, v), scale(b, t)), 1. / det),
            scale(sub(scale(b, s), scale(a, u)), 1. / det),
        ]);
    }
    // When one coordinate vanishes, recover the remaining derivative in
    // the least-squares sense. The orthogonal basis can use that axis alone.
    let one = |x: f64, y: f64| scale(add(scale(a, x), scale(b, y)), 1. / (x * x + y * y));
    match (s == 0. && u == 0., t == 0. && v == 0.) {
        (true, false) => Ok([[0.; 3], one(t, v)]),
        (false, true) => Ok([one(s, u), [0.; 3]]),
        _ => Err(D3DXERR_INVALIDDATA),
    }
}

#[derive(Clone, Copy, Default)]
struct Basis {
    axes: [Vector; 2],
    normal: Vector,
}
#[derive(Clone, Copy, Default)]
struct Sum {
    axes: [Vector; 2],
    lengths: [f64; 2],
    weight: f64,
    count: u32,
}

impl Sum {
    fn frame(&self, normal: Vector, request: &Request) -> Hr<OutputFrame> {
        let mut axes = self.axes.map(unit);
        if self.count != 0 && request.partials() {
            if self.weight == 0. || normal == [0.; 3] {
                return Err(D3DXERR_INVALIDDATA);
            }
            if request.options & NO_ORTHO == 0 {
                let [u, v] = axes.map(|partial| project(partial, normal));
                let from_u = || [u, unit(cross(normal, u))];
                let from_v = || [unit(cross(v, normal)), v];
                axes = match request.options & (FROM_U | FROM_V) {
                    FROM_U => from_u(),
                    FROM_V => from_v(),
                    _ if u == [0.; 3] => from_v(),
                    _ if v == [0.; 3] => from_u(),
                    _ => {
                        // Rotate both projected directions by equal angles,
                        // preserving the orientation of mirrored UV islands.
                        let sign = if dot(cross(u, v), normal) < 0. {
                            -1.
                        } else {
                            1.
                        };
                        let tangent = unit(add(u, scale(cross(v, normal), sign)));
                        [tangent, scale(cross(normal, tangent), sign)]
                    }
                };
            }
            for (axis, value) in axes.iter_mut().enumerate() {
                if request.outputs[axis].0 != D3DX_DEFAULT && *value == [0.; 3] {
                    return Err(D3DXERR_INVALIDDATA);
                }
                if request.options & NO_NORMALIZE != 0 {
                    *value = scale(*value, self.lengths[axis] / self.weight);
                }
            }
        }
        let output = [axes[0], axes[1], normal].map(|v| v.map(|n| n as f32));
        if output.iter().flatten().all(|n| n.is_finite()) {
            Ok(output)
        } else {
            Err(D3DXERR_INVALIDDATA)
        }
    }
}

#[derive(Clone, Copy)]
struct Face {
    basis: Basis,
    lengths: [f64; 2],
    weights: [f64; 3],
}

impl Sum {
    fn accumulate(&mut self, face: &Face, corner: usize) {
        let weight = face.weights[corner];
        for axis in 0..2 {
            self.axes[axis] = add(self.axes[axis], scale(face.basis.axes[axis], weight));
            self.lengths[axis] += face.lengths[axis] * weight;
        }
        self.weight += weight;
        self.count += 1;
    }

    fn singular(&self, threshold: f64) -> bool {
        self.count > 1
            && self.weight > 0.
            && (0..2).any(|axis| {
                self.lengths[axis] > 0. && length(self.axes[axis]) / self.weight <= threshold
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Edge {
    a: u32,
    b: u32,
    face: u32,
}

// Each connected edge contributes two links, one between each pair of
// corners representing the same point. Normal and UV continuity are separate.
#[derive(Clone, Copy)]
struct Link {
    left: u32,
    right: u32,
    hard: bool,
    seam: bool,
}

fn connect(links: &mut Vec<Link>, left: usize, right: usize, faces: &[Face], request: &Request) {
    let a = faces[left / 3].basis;
    let b = faces[right / 3].basis;
    let hard = dot(a.normal, b.normal).clamp(-1., 1.) < request.normal_edge;
    let seam = request.partials()
        && (0..2).any(|i| {
            a.axes[i] != [0.; 3]
                && b.axes[i] != [0.; 3]
                && dot(a.axes[i], b.axes[i]).clamp(-1., 1.) <= request.partial_edge
        });
    links.push(Link {
        left: left as u32,
        right: right as u32,
        hard,
        seam,
    });
}

fn edge_links(
    triangles: &[[u32; 3]],
    faces: &[Face],
    neighbors: Option<&[[u32; 3]]>,
    points: &[u32],
    request: &Request,
) -> Hr<Vec<Link>> {
    if !request.test_edges() {
        return Ok(Vec::new());
    }
    let mut links = reserve(triangles.len() * 3)?;
    if let Some(neighbors) = neighbors {
        for (face, &row) in neighbors.iter().enumerate() {
            for (edge, &other) in row.iter().enumerate() {
                if other == u32::MAX {
                    continue;
                }
                let other = other as usize;
                if other == face || other >= faces.len() || row[..edge].contains(&(other as u32)) {
                    return Err(D3DERR_INVALIDCALL);
                }
                let reverse = neighbors[other]
                    .iter()
                    .position(|&f| f as usize == face)
                    .ok_or(D3DERR_INVALIDCALL)?;
                if other < face {
                    continue;
                }
                for i in 0..2 {
                    let a = (edge + i) % 3;
                    let b = (reverse + 1 - i) % 3;
                    if points[triangles[face][a] as usize] != points[triangles[other][b] as usize] {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    connect(&mut links, 3 * face + a, 3 * other + b, faces, request);
                }
            }
        }
    } else {
        // Without caller adjacency, only identical indices connect faces.
        // Sorting also detects an edge incident to more than two faces.
        let mut edges = reserve(triangles.len() * 3)?;
        for (face, tri) in triangles.iter().enumerate() {
            for i in 0..3 {
                let (a, b) = (tri[i], tri[(i + 1) % 3]);
                if a != b {
                    edges.push(Edge {
                        a: a.min(b),
                        b: a.max(b),
                        face: face as u32,
                    });
                }
            }
        }
        edges.sort_unstable();
        let mut previous = None;
        for pair in edges.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if (a.a, a.b) != (b.a, b.b) || a.face == b.face {
                continue;
            }
            if previous == Some((a.a, a.b)) {
                return Err(D3DXERR_INVALIDDATA);
            }
            previous = Some((a.a, a.b));
            for index in [a.a, a.b] {
                let corner = |face: u32| {
                    let f = face as usize;
                    triangles[f]
                        .iter()
                        .position(|&v| v == index)
                        .map(|i| 3 * f + i)
                        .ok_or(D3DXERR_INVALIDDATA)
                };
                connect(&mut links, corner(a.face)?, corner(b.face)?, faces, request);
            }
        }
    }
    Ok(links)
}

fn filled<T: Copy>(count: usize, value: T) -> Hr<Vec<T>> {
    let mut result = reserve(count)?;
    result.resize(count, value);
    Ok(result)
}

fn join(parents: &mut [u32], i: u32, j: u32) {
    let a = representative(parents, i as usize);
    let b = representative(parents, j as usize);
    parents[a.max(b)] = a.min(b) as u32;
}

// Assign a dense group ID to each triangle corner. The second pass builds
// partial-derivative groups inside the normal groups from the first pass.
// Without a discontinuity all incident corners of a point can be combined,
// including fans meeting only at one index.
struct Groups {
    ids: Vec<u32>,
    count: usize,
}

impl Groups {
    fn build(indices: &[u32], links: &[Link], labels: &[u32], normals: Option<&Self>) -> Hr<Self> {
        const UNSET: u32 = u32::MAX;
        if links.is_empty() {
            let mut ids = reserve(indices.len())?;
            ids.extend(indices.iter().map(|&index| labels[index as usize]));
            return Ok(Self {
                ids,
                count: labels.len(),
            });
        }
        let label = |corner: u32| labels[indices[corner as usize] as usize] as usize;
        let compatible = |a: u32, b: u32| {
            label(a) == label(b) && normals.is_none_or(|n| n.ids[a as usize] == n.ids[b as usize])
        };
        let smooth =
            |l: Link| !l.hard && (normals.is_none() || !l.seam) && compatible(l.left, l.right);
        let mut parents = reserve(indices.len())?;
        parents.extend(0..indices.len() as u32);
        let mut cut = filled(labels.len(), false)?;
        for &link in links {
            if smooth(link) {
                join(&mut parents, link.left, link.right);
            } else if label(link.left) == label(link.right) {
                cut[label(link.left)] = true;
            }
        }
        let mut first = filled(labels.len(), UNSET)?;
        for i in 0..indices.len() as u32 {
            let point = label(i);
            if !cut[point] {
                if first[point] == UNSET {
                    first[point] = i;
                } else if compatible(first[point], i) {
                    join(&mut parents, first[point], i);
                }
            }
        }
        for i in 0..parents.len() {
            parents[i] = representative(&mut parents, i) as u32;
        }

        // A closed fan can reconnect the two sides of a single sharp edge
        // through its other edges. Keep the second endpoint in its own group.
        for &link in links {
            if !smooth(link) && parents[link.left as usize] == parents[link.right as usize] {
                parents[link.right as usize] = UNSET;
            }
        }
        let mut dense = filled(indices.len(), UNSET)?;
        let mut count = 0;
        for group in &mut parents {
            if *group == UNSET {
                *group = count;
                count += 1;
            } else {
                let id = &mut dense[*group as usize];
                if *id == UNSET {
                    *id = count;
                    count += 1;
                }
                *group = *id;
            }
        }
        Ok(Self {
            ids: parents,
            count: count as usize,
        })
    }
}

struct Solved {
    frames: Vec<OutputFrame>,
    mapping: Vec<u32>,
    triangles: Vec<[u32; 3]>,
    // Only a split requires copying source attributes by hand. With the
    // original topology CloneMesh already preserves all unmodified fields.
    source: Vec<u8>,
}

impl Input {
    unsafe fn same_basis_inputs(&self, data: *const u8, a: u32, b: u32, options: u32) -> Hr<bool> {
        if a == b {
            return Ok(true);
        }
        if let Some(e) = self.normal {
            if self.field::<3>(data, a, e)? != self.field::<3>(data, b, e)? {
                return Ok(false);
            }
        }
        if let Some(e) = self.texture {
            let left = self.field::<2>(data, a, e)?;
            let right = self.field::<2>(data, b, e)?;
            for (axis, flag) in [WRAP_U, WRAP_V].into_iter().enumerate() {
                let delta = (left[axis] - right[axis]).abs();
                if delta != 0. && (options & flag == 0 || delta != 1.) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    unsafe fn face(&self, vertices: *const u8, tri: [u32; 3], request: &Request) -> Hr<Face> {
        let mut points = [[0.; 3]; 3];
        let mut uv = [[0.; 2]; 3];
        for (i, &index) in tri.iter().enumerate() {
            points[i] = self.field(vertices, index, self.position)?;
            if let Some(texture) = self.texture {
                uv[i] = self.field(vertices, index, texture)?;
            }
        }
        let a = sub(points[1], points[0]);
        let b = sub(points[2], points[0]);
        let orthogonal = cross(a, b);
        let area = length(orthogonal);
        let normal = if request.options & CW == 0 {
            unit(orthogonal)
        } else {
            scale(unit(orthogonal), -1.)
        };
        let partials = if request.partials() {
            if area == 0. {
                return Err(D3DXERR_INVALIDDATA);
            }
            derivatives(a, b, uv_edges(uv, request.options)?)?
        } else {
            [[0.; 3]; 2]
        };
        let weights = std::array::from_fn(|i| match request.options & (EQUAL | AREA) {
            EQUAL => 1.,
            AREA => area,
            _ if area == 0. => 0.,
            _ => {
                let a = sub(points[(i + 1) % 3], points[i]);
                let b = sub(points[(i + 2) % 3], points[i]);
                area.atan2(dot(a, b))
            }
        });
        Ok(Face {
            basis: Basis {
                axes: partials.map(unit),
                normal,
            },
            lengths: partials.map(length),
            weights,
        })
    }

    unsafe fn generate(
        &self,
        vertices: *const u8,
        mut triangles: Vec<[u32; 3]>,
        neighbors: Option<&[[u32; 3]]>,
        representatives: Option<Vec<u32>>,
        request: &Request,
    ) -> Hr<Solved> {
        let count = self.count as usize;
        checked_range(vertices, count * self.stride, false)?;
        let mut faces = reserve(triangles.len())?;
        for &tri in &triangles {
            faces.push(self.face(vertices, tri, request)?);
        }
        let mut points = match representatives {
            Some(reps) => reps,
            None => {
                let mut points = reserve(count)?;
                points.extend(0..self.count);
                points
            }
        };
        let links = edge_links(&triangles, &faces, neighbors, &points, request)?;
        let indices = triangles.as_flattened();
        let normals = Groups::build(indices, &links, &points, None)?;
        let mut normal_sums = Vec::new();
        if self.normal.is_none() {
            normal_sums = filled(normals.count, [0.; 3])?;
            for (corner, &group) in normals.ids.iter().enumerate() {
                let face = &faces[corner / 3];
                let n = &mut normal_sums[group as usize];
                *n = add(*n, scale(face.basis.normal, face.weights[corner % 3]));
            }
        }
        // A texture seam can have smooth normals even where the partials
        // belong to different UV islands or the input normals differ.
        let mut sums = Vec::new();
        let partials = if request.partials() {
            for (i, point) in points.iter_mut().enumerate() {
                if !self.same_basis_inputs(vertices, i as u32, *point, request.options)? {
                    *point = i as u32;
                }
            }
            let groups = Groups::build(indices, &links, &points, Some(&normals))?;
            sums = filled(groups.count, Sum::default())?;
            for (corner, &group) in groups.ids.iter().enumerate() {
                sums[group as usize].accumulate(&faces[corner / 3], corner % 3);
            }
            Some(groups)
        } else {
            None
        };
        let groups = partials.as_ref().unwrap_or(&normals);
        // Preserve the original index for the first group at every vertex,
        // including unused vertices. Duplicate only the groups that differ.
        let mut mapping = reserve(count)?;
        mapping.extend(0..self.count);
        let mut frames = filled(count, [[0.; 3]; 3])?;
        if let Some(element) = self.normal {
            for (i, frame) in frames.iter_mut().enumerate() {
                frame[2] = unit(self.field(vertices, i as u32, element)?).map(|v| v as f32);
            }
        }
        let mut first = filled(count, u32::MAX)?;
        let mut duplicates = HashMap::new();
        for (corner, index) in triangles.as_flattened_mut().iter_mut().enumerate() {
            let input = *index as usize;
            let mut group = groups.ids[corner];
            let sum = sums.get(group as usize).copied().unwrap_or_default();
            let sum = if sum.singular(request.singular_point) {
                // A singular point is split once per incident triangle.
                group = groups.count as u32 + corner as u32;
                let mut one = Sum::default();
                one.accumulate(&faces[corner / 3], corner % 3);
                one
            } else {
                sum
            };
            if first[input] == u32::MAX {
                first[input] = group;
            } else if first[input] == group {
                continue;
            } else {
                if request.options & IN_PLACE != 0 {
                    return Err(D3DXERR_INVALIDDATA);
                }
                let key = (*index, group);
                if let Some(&previous) = duplicates.get(&key) {
                    *index = previous;
                    continue;
                }
                duplicates.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                frames.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                mapping.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                let new_index = mapping.len() as u32;
                mapping.push(*index);
                frames.push([[0.; 3]; 3]);
                duplicates.insert(key, new_index);
                *index = new_index;
            }
            let normal = if let Some(element) = self.normal {
                self.field(vertices, input as u32, element)?
            } else {
                normal_sums[normals.ids[corner] as usize]
            };
            frames[*index as usize] = sum.frame(unit(normal), request)?;
        }
        Ok(Solved {
            frames,
            mapping,
            triangles,
            source: Vec::new(),
        })
    }
}

unsafe fn write_frames(
    data: *mut u8,
    stride: usize,
    slots: OutputSlots,
    frames: &[OutputFrame],
) -> Hr<()> {
    let bytes = stride
        .checked_mul(frames.len())
        .filter(|&n| n <= u32::MAX as usize)
        .ok_or(D3DERR_INVALIDCALL)?;
    checked_range(data, bytes, true)?;
    for (i, frame) in frames.iter().enumerate() {
        for (element, value) in slots.into_iter().zip(frame) {
            if let Some(element) = element {
                let dst = data.add(i * stride + element.offset as usize);
                dst.cast::<[f32; 3]>().write_unaligned(*value);
                if element.elem_type == 3 {
                    dst.add(12).cast::<f32>().write_unaligned(1.);
                }
            }
        }
    }
    Ok(())
}

const LOCK_ATTRIBUTES: usize = 24;
const READ_ONLY: u32 = 0x10;

unsafe fn split_mesh(
    mesh: Mesh,
    input: &Input,
    declaration: &Declaration,
    slots: OutputSlots,
    solved: &Solved,
    device: &Interface,
) -> Hr<Interface> {
    let attributes = mesh.with_buffer(LOCK_ATTRIBUTES, READ_ONLY, |data| {
        let ptr = data.cast::<u32>();
        checked_range(ptr, input.faces as usize, false)?;
        let mut ids = reserve(input.faces as usize)?;
        for i in 0..input.faces as usize {
            ids.push(ptr.add(i).read_unaligned());
        }
        Ok(ids)
    })?;
    let count = solved.mapping.len();
    let mut options = input.options & !SHARE_VB;
    // D3DX reserves the last representable index as an unused marker.
    if count > u16::MAX as usize || input.faces > u16::MAX as u32 {
        options |= 1;
    }
    let mut output = null_mut();
    let hr = D3DXCreateMesh(
        input.faces,
        count as u32,
        options,
        declaration.as_ptr(),
        device.ptr(),
        &mut output,
    );
    if hr < 0 {
        return Err(hr);
    }
    let owned = Interface::adopt(output)?;
    let target = Mesh(output);
    let stride = target.get(8)? as usize;
    check_declaration(declaration, stride)?;
    target.with_buffer(BASE_LOCK_VERTEX, 0, |data| {
        checked_range(data, count * stride, true)?;
        for (i, &original) in solved.mapping.iter().enumerate() {
            let source = solved.source.as_ptr().add(input.stride * original as usize);
            let dst = data.add(stride * i);
            // Existing fields keep their original offsets. Align any new
            // fields after the original bytes and initialize only the gap.
            let bytes = stride.min(input.stride);
            std::ptr::copy_nonoverlapping(source, dst, bytes);
            if bytes < stride {
                dst.add(bytes).write_bytes(0, stride - bytes);
            }
        }
        write_frames(data, stride, slots, &solved.frames)
    })?;
    target.with_buffer(BASE_LOCK_INDEX, 0, |data| {
        if options & 1 != 0 {
            let ptr = data.cast::<[u32; 3]>();
            checked_range(ptr, solved.triangles.len(), true)?;
            for (i, tri) in solved.triangles.iter().enumerate() {
                ptr.add(i).write_unaligned(*tri);
            }
        } else {
            let ptr = data.cast::<[u16; 3]>();
            checked_range(ptr, solved.triangles.len(), true)?;
            for (i, tri) in solved.triangles.iter().enumerate() {
                ptr.add(i).write_unaligned(tri.map(|v| v as u16));
            }
        }
        Ok(())
    })?;
    target.with_buffer(LOCK_ATTRIBUTES, 0, |data| {
        let ptr = data.cast::<u32>();
        checked_range(ptr, attributes.len(), true)?;
        for (i, &id) in attributes.iter().enumerate() {
            ptr.add(i).write_unaligned(id);
        }
        Ok(())
    })?;
    Ok(owned)
}

unsafe fn clone_mesh(
    mesh: Mesh,
    input: &Input,
    declaration: &Declaration,
    slots: OutputSlots,
    solved: &Solved,
) -> Hr<Interface> {
    let mut device = null_mut::<c_void>();
    mesh.request(10, addr_of_mut!(device) as u64, 0)?;
    let device = Interface::adopt(device)?;
    if !solved.source.is_empty() {
        return split_mesh(mesh, input, declaration, slots, solved, &device);
    }
    let mut clone = null_mut::<c_void>();
    // CloneMesh preserves the original indices and attributes. Sharing the
    // vertex buffer would allow writes through the clone to alter the input.
    let hr = crate::call_guest8(
        checked_method(mesh.0, 12)?,
        mesh.0 as u64,
        (input.options & !SHARE_VB) as u64,
        declaration.as_ptr() as u64,
        device.ptr() as u64,
        addr_of_mut!(clone) as u64,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let owned = Interface::adopt(clone)?;
    let target = Mesh(clone);
    if clone == mesh.0
        || target.get(5)? != input.count
        || target.get(4)? != input.faces
        || target.declaration(false)? != *declaration
    {
        return Err(D3DXERR_INVALIDDATA);
    }
    let stride = target.get(8)? as usize;
    check_declaration(declaration, stride)?;
    target.with_buffer(BASE_LOCK_VERTEX, 0, |data| {
        write_frames(data, stride, slots, &solved.frames)
    })?;
    Ok(owned)
}

unsafe fn run(
    mesh: Mesh,
    request: Request,
    adjacency: *const u32,
    output: *mut *mut c_void,
    mapping: *mut *mut c_void,
) -> Hr<()> {
    request.validate()?;
    let in_place = request.options & IN_PLACE != 0;
    if mesh.0.is_null() || (!in_place && output.is_null()) {
        return Err(D3DERR_INVALIDCALL);
    }
    if !in_place {
        checked_range(output, 1, true)?;
        if !mapping.is_null() && (output as usize).abs_diff(mapping as usize) < size_of::<usize>() {
            return Err(D3DERR_INVALIDCALL);
        }
    }
    if !mapping.is_null() {
        checked_range(mapping, 1, true)?;
    }
    if !in_place {
        output.write_unaligned(null_mut());
    }
    if !mapping.is_null() {
        mapping.write_unaligned(null_mut());
    }

    // The standard normals-only call is exactly D3DXComputeNormals.
    if request.options == (IN_PLACE | NORMALS)
        && !request.partials()
        && request.outputs[2] == (NORMAL, 0)
        && !request.test_edges()
        && mapping.is_null()
    {
        let hr = compute_normals(mesh.0, adjacency);
        return if hr < 0 { Err(hr) } else { Ok(()) };
    }

    let input = Input::read(mesh, &request)?;
    let declaration = input.output_declaration(&request)?;
    let slots = output_slots(&declaration, &request)?;
    let reps = mesh.point_reps(adjacency, input.faces, input.count)?;
    if reps
        .as_ref()
        .is_some_and(|r| r.iter().any(|&rep| r[rep as usize] != rep))
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let neighbors = if !adjacency.is_null() && request.test_edges() {
        let links = adjacency.cast::<[u32; 3]>();
        checked_range(links, input.faces as usize, false)?;
        let mut owned = reserve(input.faces as usize)?;
        for i in 0..input.faces as usize {
            owned.push(links.add(i).read_unaligned());
        }
        Some(owned)
    } else {
        None
    };
    let triangles = mesh.with_buffer(BASE_LOCK_INDEX, 0, |indices| {
        read_triangles(
            indices.cast(),
            input.faces,
            input.count,
            input.options & 1 != 0,
        )
    })?;
    let solved = mesh.with_buffer(BASE_LOCK_VERTEX, 0, |data| {
        let mut solved = input.generate(data, triangles, neighbors.as_deref(), reps, &request)?;
        if in_place {
            write_frames(data, input.stride, slots, &solved.frames)?;
        } else if solved.mapping.len() > input.count as usize {
            // The temporary graph is gone. Snapshot the validated source
            // bytes while still locked, before creating a different mesh.
            let size = input.count as usize * input.stride;
            let outputs = solved.frames.len() * (size_of::<OutputFrame>() + size_of::<u32>())
                + input.faces as usize * (size_of::<[u32; 3]>() + size_of::<u32>());
            if size + outputs > MAX_BUFFER {
                return Err(E_OUTOFMEMORY);
            }
            solved.source = reserve(size)?;
            solved
                .source
                .extend_from_slice(std::slice::from_raw_parts(data, size));
        }
        Ok(solved)
    })?;
    let mut map = Vec::new();
    if !mapping.is_null() {
        map = reserve(solved.mapping.len() * 4)?;
        for &index in &solved.mapping {
            map.extend_from_slice(&index.to_le_bytes());
        }
    }
    let cloned = if in_place {
        None
    } else {
        Some(clone_mesh(mesh, &input, &declaration, slots, &solved)?)
    };
    if cloned.is_some() {
        checked_range(output, 1, true)?;
    }
    if !mapping.is_null() {
        checked_range(mapping, 1, true)?;
        mapping.write_unaligned(blob::new(map));
    }
    if let Some(object) = cloned {
        output.write_unaligned(object.into_raw());
    }
    Ok(())
}

// Win64 slots 12..14 contain FLOATs on the stack, not in XMM registers.
// Reserve an eight-byte Darwin slot for each stacked scalar, including the
// normal index and flags at slots 9 and 10. Ignore all upper DWORDs.
pub unsafe extern "win64" fn D3DXComputeTangentFrameEx(
    mesh: *mut c_void,
    texture_semantic: u32,
    texture_index: u32,
    u_semantic: u32,
    u_index: u32,
    v_semantic: u32,
    v_index: u32,
    normal_semantic: u32,
    normal_index: usize,
    options: usize,
    adjacency: *const u32,
    partial_edge: usize,
    singular_point: usize,
    normal_edge: usize,
    output: *mut *mut c_void,
    mapping: *mut *mut c_void,
) -> HRESULT {
    let threshold = |value: usize| f64::from(f32::from_bits(value as u32));
    let request = Request {
        texture: (texture_semantic, texture_index),
        outputs: [
            (u_semantic, u_index),
            (v_semantic, v_index),
            (normal_semantic, normal_index as u32),
        ],
        options: options as u32,
        partial_edge: threshold(partial_edge),
        singular_point: threshold(singular_point),
        normal_edge: threshold(normal_edge),
    };
    run(Mesh(mesh), request, adjacency, output, mapping)
        .err()
        .unwrap_or(S_OK)
}

// Both legacy wrappers intentionally store U in BINORMAL and V in TANGENT.
// Microsoft documents this reversed order for backward compatibility.
pub unsafe extern "win64" fn D3DXComputeTangentFrame(mesh: *mut c_void, options: u32) -> HRESULT {
    let request = Request {
        texture: (TEXCOORD, 0),
        outputs: [(BINORMAL, 0), (TANGENT, 0), (NORMAL, 0)],
        options: options | IN_PLACE,
        partial_edge: f64::from(0.01f32),
        singular_point: 0.25,
        normal_edge: f64::from(0.01f32),
    };
    run(Mesh(mesh), request, null(), null_mut(), null_mut())
        .err()
        .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DXComputeTangent(
    mesh: *mut c_void,
    stage: u32,
    tangent_index: u32,
    binormal_index: u32,
    wrap: u32,
    adjacency: *const u32,
) -> HRESULT {
    if stage == D3DX_DEFAULT || wrap > 1 {
        return D3DERR_INVALIDCALL;
    }
    let semantic = |usage, index| {
        if index == D3DX_DEFAULT {
            OMIT
        } else {
            (usage, index)
        }
    };
    let request = Request {
        texture: (TEXCOORD, stage),
        outputs: [
            semantic(BINORMAL, binormal_index),
            semantic(TANGENT, tangent_index),
            OMIT,
        ],
        options: IN_PLACE | FROM_U | if wrap != 0 { WRAP_U | WRAP_V } else { 0 },
        partial_edge: -1.01,
        singular_point: -0.01,
        normal_edge: -1.01,
    };
    run(Mesh(mesh), request, adjacency, null_mut(), null_mut())
        .err()
        .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw, register_vtable_once};
    use crate::types::E_FAIL;
    use std::sync::OnceLock;

    #[test]
    fn tangent_bindings_match_each_version() {
        for version in 24..=43 {
            let dll = format!("d3dx9_{version}.dll");
            for (name, entry) in [
                ("D3DXComputeTangent", D3DXComputeTangent as *const ()),
                (
                    "D3DXComputeTangentFrame",
                    D3DXComputeTangentFrame as *const (),
                ),
                (
                    "D3DXComputeTangentFrameEx",
                    D3DXComputeTangentFrameEx as *const (),
                ),
            ] {
                assert_eq!(crate::lookup(&dll, name), Some(entry), "{dll}!{name}");
            }
        }
        unsafe {
            let frame: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT =
                std::mem::transmute(crate::lookup("d3dx9_24", "D3DXComputeTangentFrame").unwrap());
            assert_eq!(frame(null_mut(), 0), D3DERR_INVALIDCALL);
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Fixture {
        table: *const usize,
        elements: Declaration,
        count: u32,
        faces: u32,
        stride: usize,
        options: u32,
        refs: i32,
        calls: [u32; 26],
        fail: usize,
        target: *mut Self,
        representatives: [u32; 6],
        vertices: [u8; 482],
        indices: [u8; 26],
    }

    const FAILED: u64 = E_FAIL as u32 as u64;

    unsafe extern "win64" fn method<const SLOT: usize>(
        this: u64,
        a: u64,
        b: u64,
        c: u64,
        d: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let ptr = this as *mut Fixture;
        let mut m = ptr.read_unaligned();
        m.calls[SLOT] += 1;
        if SLOT == m.fail {
            ptr.write_unaligned(m);
            return FAILED;
        }
        let value = match SLOT {
            2 => {
                m.refs -= 1;
                m.refs as u64
            }
            4 => m.faces as u64,
            5 => m.count as u64,
            7 if a != 0 => {
                (a as *mut Declaration).write_unaligned(m.elements);
                0
            }
            8 => m.stride as u64,
            9 => m.options as u64,
            10 if a != 0 => {
                m.refs += 1;
                (a as *mut *mut Fixture).write_unaligned(ptr);
                0
            }
            12 if !m.target.is_null()
                && a as u32 == m.options & !SHARE_VB
                && b != 0
                && c == this
                && d != 0 =>
            {
                let mut dst = m.target.read_unaligned();
                dst.elements = (b as *const Declaration).read_unaligned();
                let stride = dst
                    .elements
                    .iter()
                    .take_while(|e| e.stream != 0xff)
                    .map(|e| e.offset as usize + TYPE_SIZE[e.elem_type as usize] as usize)
                    .max()
                    .unwrap_or(0);
                if stride < m.stride || stride > 80 || m.count > 6 {
                    return FAILED;
                }
                dst.stride = stride;
                dst.count = m.count;
                dst.faces = m.faces;
                dst.options = a as u32;
                dst.refs = 1;
                dst.indices = m.indices;
                dst.vertices.fill(0xcd);
                for i in 0..m.count as usize {
                    let begin = 1 + i * m.stride;
                    let out = 1 + i * stride;
                    dst.vertices[out..out + m.stride]
                        .copy_from_slice(&m.vertices[begin..begin + m.stride]);
                }
                m.target.write_unaligned(dst);
                (d as *mut *mut Fixture).write_unaligned(m.target);
                0
            }
            15 | 17 if a == 0 && b != 0 => {
                let data = if SLOT == 15 {
                    addr_of_mut!((*ptr).vertices).cast::<u8>()
                } else {
                    addr_of_mut!((*ptr).indices).cast::<u8>()
                };
                (b as *mut *mut u8).write_unaligned(data.add(1));
                0
            }
            16 | 18 => 0,
            21 if a != 0 && b != 0 => {
                for i in 0..m.count as usize {
                    (b as *mut u32).add(i).write_unaligned(m.representatives[i]);
                }
                0
            }
            _ => FAILED,
        };
        ptr.write_unaligned(m);
        value
    }

    impl Fixture {
        fn triangle(wide: bool) -> Self {
            static TABLE: OnceLock<[usize; 26]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                let mut methods = [0; 26];
                macro_rules! slots {
                    ($($n:literal),*) => {
                        $(methods[$n] = method::<$n> as *const () as usize;)*
                    };
                }
                slots!(2, 4, 5, 7, 8, 9, 10, 12, 15, 16, 17, 18, 21, 24, 25);
                methods
            });
            let mut elements = [END; 65];
            for (slot, (offset, elem_type, usage)) in elements.iter_mut().zip([
                (0, 2, POSITION),
                (12, 3, NORMAL),
                (28, 1, TEXCOORD),
                (36, 2, TANGENT),
                (48, 2, BINORMAL),
            ]) {
                *slot = Element {
                    stream: 0,
                    offset,
                    elem_type,
                    method: 0,
                    usage: usage as u8,
                    usage_index: 0,
                };
            }
            let mut result = Fixture {
                table,
                elements,
                count: 3,
                faces: 1,
                stride: 64,
                options: u32::from(wide),
                refs: 1,
                calls: [0; 26],
                fail: 0,
                target: null_mut(),
                representatives: [0, 1, 2, 3, 4, 5],
                vertices: [0xcd; 482],
                indices: [0xcd; 26],
            };
            result.geometry(
                &[
                    ([0., 0., 0.], [0., 0.]),
                    ([2., 0., 0.], [1., 0.]),
                    ([0., 3., 0.], [0., 1.]),
                ],
                &[[0, 1, 2]],
            );
            result
        }
        fn geometry(&mut self, vertices: &[([f32; 3], [f32; 2])], triangles: &[[u32; 3]]) {
            self.count = vertices.len() as u32;
            self.faces = triangles.len() as u32;
            for (i, &(p, uv)) in vertices.iter().enumerate() {
                self.set(i, 0, &p);
                self.set(i, 12, &[0., 0., 2., 99.]);
                self.set(i, 28, &uv);
            }
            for (i, &index) in triangles.iter().flatten().enumerate() {
                let size = if self.options & 1 != 0 { 4 } else { 2 };
                self.indices[1 + i * size..1 + (i + 1) * size]
                    .copy_from_slice(&index.to_le_bytes()[..size]);
            }
        }
        fn set(&mut self, index: usize, offset: usize, vals: &[f32]) {
            let start = 1 + index * self.stride + offset;
            for (word, &value) in self.vertices[start..].chunks_exact_mut(4).zip(vals) {
                word.copy_from_slice(&value.to_le_bytes());
            }
        }
        fn get<const N: usize>(&self, index: usize, offset: usize) -> [f32; N] {
            let start = 1 + index * self.stride + offset;
            std::array::from_fn(|k| {
                let i = start + 4 * k;
                f32::from_le_bytes(self.vertices[i..i + 4].try_into().unwrap())
            })
        }
        fn raw(&mut self) -> *mut c_void {
            (self as *mut Self).cast()
        }
        fn balanced(&self) {
            assert_eq!(self.refs, 1);
            assert_eq!(self.calls[15], self.calls[16]);
            assert_eq!(self.calls[17], self.calls[18]);
        }
    }

    fn request(options: u32) -> Request {
        Request {
            texture: (TEXCOORD, 0),
            outputs: [(TANGENT, 0), (BINORMAL, 0), (NORMAL, 0)],
            options,
            partial_edge: -1.01,
            singular_point: -0.01,
            normal_edge: -1.01,
        }
    }

    unsafe fn ex(
        mesh: &mut Fixture,
        req: Request,
        adjacency: *const u32,
        output: *mut *mut c_void,
        mapping: *mut *mut c_void,
    ) -> HRESULT {
        let high = 0xbaad_f00d_0000_0000usize;
        let float = |x: f64| high | (x as f32).to_bits() as usize;
        let [u, v, n] = req.outputs;
        D3DXComputeTangentFrameEx(
            mesh.raw(),
            req.texture.0,
            req.texture.1,
            u.0,
            u.1,
            v.0,
            v.1,
            n.0,
            high | n.1 as usize,
            high | req.options as usize,
            adjacency,
            float(req.partial_edge),
            float(req.singular_point),
            float(req.normal_edge),
            output,
            mapping,
        )
    }

    unsafe fn apply(mesh: &mut Fixture, req: Request) -> HRESULT {
        ex(mesh, req, null(), null_mut(), null_mut())
    }

    fn near<const N: usize>(actual: [f32; N], expected: [f32; N]) {
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 1e-5),
            "actual {actual:?}, expected {expected:?}"
        );
    }

    #[test]
    fn legacy_wrappers_reverse_partials_and_preserve_omitted_fields() {
        unsafe {
            for wide in [false, true] {
                let mut m = Fixture::triangle(wide);
                let original = m.vertices;
                assert_eq!(
                    D3DXComputeTangent(m.raw(), 0, 0, D3DX_DEFAULT, 0, null()),
                    S_OK
                );
                for i in 0..3 {
                    near(m.get(i, 36), [0., 1., 0.]);
                    near(m.get(i, 12), [0., 0., 2., 99.]);
                    let off = 1 + i * m.stride;
                    assert_eq!(
                        &m.vertices[off + 48..off + 64],
                        &original[off + 48..off + 64]
                    );
                }
                assert_eq!(D3DXComputeTangentFrame(m.raw(), 0), S_OK);
                for i in 0..3 {
                    near(m.get(i, 36), [0., 1., 0.]);
                    near(m.get(i, 48), [1., 0., 0.]);
                    near(m.get(i, 12), [0., 0., 1., 1.]);
                    let off = 1 + i * m.stride;
                    assert_eq!(&m.vertices[off..off + 12], &original[off..off + 12]);
                    assert_eq!(
                        &m.vertices[off + 28..off + 36],
                        &original[off + 28..off + 36]
                    );
                    assert_eq!(
                        &m.vertices[off + 60..off + 64],
                        &original[off + 60..off + 64]
                    );
                }
                assert_eq!((m.vertices[0], m.vertices[193]), (0xcd, 0xcd));
                m.balanced();
            }
        }
    }

    #[test]
    fn ex_semantic_indices_winding_and_stretched_partials() {
        unsafe {
            let mut m = Fixture::triangle(true);
            let mut req = request(IN_PLACE | NORMALS | NO_NORMALIZE | NO_ORTHO);
            m.elements[2].usage_index = 3;
            m.elements[3].usage_index = 2;
            m.elements[4].usage_index = 4;
            m.elements[1].usage_index = 5;
            req.texture.1 = 3;
            req.outputs = [(TANGENT, 2), (BINORMAL, 4), (NORMAL, 5)];
            let mut unused = 0x1234usize as *mut c_void;
            assert_eq!(ex(&mut m, req, null(), &mut unused, null_mut()), S_OK);
            assert_eq!(unused as usize, 0x1234);
            near(m.get(0, 36), [2., 0., 0.]);
            near(m.get(0, 48), [0., 3., 0.]);
            req.options = IN_PLACE | NORMALS | FROM_U | CW;
            assert_eq!(apply(&mut m, req), S_OK);
            near(m.get(1, 36), [1., 0., 0.]);
            near(m.get(1, 48), [0., -1., 0.]);
            near(m.get(1, 12), [0., 0., -1., 1.]);
            m.balanced();
        }
    }

    #[test]
    fn wrap_mirrored_texture_and_missing_axis_fallback() {
        unsafe {
            let mut m = Fixture::triangle(false);
            let base = IN_PLACE | NORMALS;
            m.set(0, 28, &[0.95, 0.2]);
            m.set(1, 28, &[0.05, 0.2]);
            m.set(2, 28, &[0.95, 0.4]);
            assert_eq!(apply(&mut m, request(base)), S_OK);
            near(m.get(0, 36), [-1., 0., 0.]);
            near(m.get(0, 48), [0., 1., 0.]);
            assert_eq!(apply(&mut m, request(base | WRAP_U | WRAP_V)), S_OK);
            near(m.get(0, 36), [1., 0., 0.]);
            near(m.get(0, 48), [0., 1., 0.]);
            for i in 0..3 {
                m.set(i, 28, &[0., if i == 2 { 1. } else { 0. }]);
            }
            assert_eq!(apply(&mut m, request(base)), S_OK);
            near(m.get(0, 36), [1., 0., 0.]);
            near(m.get(0, 48), [0., 1., 0.]);
            let before = m.vertices;
            assert_eq!(apply(&mut m, request(base | FROM_U)), D3DXERR_INVALIDDATA);
            assert_eq!(m.vertices, before);
            m.balanced();
        }
    }

    #[test]
    fn weighted_normals_and_split_thresholds_are_transactional() {
        unsafe {
            let mut m = Fixture::triangle(true);
            m.geometry(
                &[
                    ([0., 0., 0.], [0., 0.]),
                    ([2., 0., 0.], [1., 0.]),
                    ([0., 3., 0.], [0., 1.]),
                    ([0., 0., 1.], [0., 1.]),
                ],
                &[[0, 1, 2], [0, 3, 1]],
            );
            let mut req = request(IN_PLACE | NORMALS);
            req.texture = OMIT;
            req.outputs = [OMIT, OMIT, (NORMAL, 0)];
            for weight in [0, EQUAL, AREA] {
                req.options = IN_PLACE | NORMALS | weight;
                assert_eq!(apply(&mut m, req), S_OK);
                let ratio = if weight == AREA { 3.0f32 } else { 1. };
                let y = 1. / (1. + ratio * ratio).sqrt();
                near(m.get(0, 12), [0., y, y * ratio]);
            }
            let before = m.vertices;
            req.normal_edge = 0.01;
            assert_eq!(apply(&mut m, req), D3DXERR_INVALIDDATA);
            assert_eq!(m.vertices, before);
            req.options = IN_PLACE | NORMALS | EQUAL | AREA;
            assert_eq!(apply(&mut m, req), D3DERR_INVALIDCALL);
            req.options = IN_PLACE;
            assert_eq!(apply(&mut m, req), D3DERR_INVALIDCALL);
            m.balanced();
        }
    }

    #[test]
    fn incompatible_partials_and_singular_vertices_fail_before_writes() {
        unsafe {
            let mut m = Fixture::triangle(false);
            let mut req = request(IN_PLACE | NORMALS);
            req.partial_edge = 0.0;
            m.geometry(
                &[
                    ([0., 0., 0.], [0., 0.]),
                    ([2., 0., 0.], [1., 0.]),
                    ([0., 3., 0.], [0., 1.]),
                    ([2., 3., 0.], [0., 0.]),
                ],
                &[[0, 1, 2], [1, 3, 2]],
            );
            let before = m.vertices;
            assert_eq!(apply(&mut m, req), D3DXERR_INVALIDDATA);
            assert_eq!(m.vertices, before);
            let links = [u32::MAX, 1, u32::MAX, u32::MAX, u32::MAX, 0];
            assert_eq!(
                ex(&mut m, req, links.as_ptr(), null_mut(), null_mut()),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(m.vertices, before);
            req.options = NORMALS;
            m.fail = LOCK_ATTRIBUTES;
            let mut clone = 1usize as *mut c_void;
            let mut mapping = 1usize as *mut c_void;
            assert_eq!(ex(&mut m, req, null(), &mut clone, &mut mapping), E_FAIL);
            assert!(clone.is_null() && mapping.is_null());
            assert_eq!(m.calls[LOCK_ATTRIBUTES], 1);
            m.fail = 0;
            assert_eq!(m.calls[12], 0);
            m.geometry(
                &[
                    ([0., 0., 0.], [0., 0.]),
                    ([1., 0., 0.], [1., 0.]),
                    ([0., 1., 0.], [0., 1.]),
                    ([-1., 0., 0.], [1., 0.]),
                    ([0., -1., 0.], [0., 1.]),
                ],
                &[[0, 1, 2], [0, 3, 4]],
            );
            let before = m.vertices;
            req = request(IN_PLACE | NORMALS);
            req.singular_point = 0.25;
            assert_eq!(apply(&mut m, req), D3DXERR_INVALIDDATA);
            assert_eq!(m.vertices, before);
            m.balanced();
        }
    }

    #[test]
    fn cloning_extends_declaration_and_returns_identity_mapping() {
        unsafe {
            let mut input = Fixture::triangle(true);
            input.elements[3..].fill(END);
            input.stride = 36;
            input.options |= SHARE_VB;
            input.geometry(
                &[
                    ([0., 0., 0.], [0., 0.]),
                    ([2., 0., 0.], [1., 0.]),
                    ([0., 3., 0.], [0., 1.]),
                ],
                &[[0, 1, 2]],
            );
            let mut target = Fixture::triangle(true);
            input.target = addr_of_mut!(target);
            let original = input.vertices;
            let mut clone_storage = [0x5au8; 10];
            let clone = clone_storage.as_mut_ptr().add(1).cast::<*mut c_void>();
            let mut map_storage = [0x5au8; 10];
            let map = map_storage.as_mut_ptr().add(1).cast::<*mut c_void>();
            let req = request(NORMALS);
            assert_eq!(ex(&mut input, req, null(), clone, map), S_OK);
            assert_eq!(clone.read_unaligned(), target.raw());
            assert_eq!(
                (
                    clone_storage[0],
                    clone_storage[9],
                    map_storage[0],
                    map_storage[9]
                ),
                (0x5a, 0x5a, 0x5a, 0x5a)
            );
            assert_eq!(
                (input.calls[10], input.calls[12], input.calls[2]),
                (1, 1, 1)
            );
            assert_eq!(input.vertices, original);
            assert_eq!(target.options, 1);
            assert_eq!(target.stride, 60);
            assert_eq!(target.indices, input.indices);
            near(target.get(0, 36), [1., 0., 0.]);
            near(target.get(0, 48), [0., 1., 0.]);
            let blob = map.read_unaligned();
            assert_eq!(com_call_slot_raw(blob, 4, &[]), Some(12));
            let bytes = com_call_slot_raw(blob, 3, &[]).unwrap() as *const [u32; 3];
            assert_eq!(bytes.read_unaligned(), [0, 1, 2]);
            assert_eq!(com_call_release(blob), 0);
            input.balanced();
            target.balanced();
            assert_eq!(com_call_release(clone.read_unaligned()), 0);
            target.fail = 16;
            assert_eq!(ex(&mut input, req, null(), clone, map), E_FAIL);
            assert!(clone.read_unaligned().is_null() && map.read_unaligned().is_null());
            assert_eq!(target.refs, 0);
            assert_eq!(input.vertices, original);
            input.balanced();
        }
    }

    #[test]
    fn malformed_geometry_layout_and_callback_failures() {
        unsafe {
            let mut m = Fixture::triangle(false);
            let mut req = request(IN_PLACE | NORMALS);
            for flags in [EQUAL | AREA, FROM_U | FROM_V, FROM_U | NO_ORTHO, 0x80000000] {
                req.options = IN_PLACE | NORMALS | flags;
                assert_eq!(apply(&mut m, req), D3DERR_INVALIDCALL);
            }
            assert_eq!(
                D3DXComputeTangent(m.raw(), 0, D3DX_DEFAULT, D3DX_DEFAULT, 0, null()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXComputeTangent(m.raw(), D3DX_DEFAULT, 0, 0, 0, null()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXComputeTangent(m.raw(), 0, 0, 0, 2, null()),
                D3DERR_INVALIDCALL
            );
            req = request(IN_PLACE | NORMALS);
            req.normal_edge = f64::NAN;
            assert_eq!(apply(&mut m, req), D3DERR_INVALIDCALL);
            assert_eq!(m.calls[7], 0);
            req.normal_edge = -1.01;
            let mut invalid = m;
            invalid.elements[4].offset = 44;
            assert_eq!(apply(&mut invalid, req), D3DERR_INVALIDCALL);
            invalid = m;
            invalid.indices[1] = 3;
            assert_eq!(apply(&mut invalid, req), D3DERR_INVALIDCALL);
            assert_eq!(invalid.calls[15], 0);
            invalid.balanced();
            invalid = m;
            invalid.set(1, 28, &[f32::INFINITY, 0.]);
            let before = invalid.vertices;
            assert_eq!(apply(&mut invalid, req), D3DXERR_INVALIDDATA);
            assert_eq!(invalid.vertices, before);
            invalid.balanced();
            for fail in [7, 15, 17, 18] {
                invalid = m;
                invalid.fail = fail;
                assert_eq!(apply(&mut invalid, req), E_FAIL);
                assert_eq!(invalid.vertices, m.vertices);
                assert_eq!(invalid.calls[16], 0);
            }
            let mut large = m;
            large.faces = u32::MAX;
            assert_eq!(apply(&mut large, req), E_OUTOFMEMORY);
            assert_eq!(large.calls[17], 0);
            assert_eq!(apply(&mut m, request(NORMALS)), D3DERR_INVALIDCALL);
        }
    }

    #[test]
    fn split_mesh_rebuilds_indices_preserves_attributes_and_maps_duplicates() {
        use super::super::mesh_object::tests::TestDevice;
        unsafe {
            // Each fixture has two faces. They meet at a hard normal edge,
            // a partial-derivative discontinuity, or a singular point.
            for case in 0..3 {
                for wide in [false, true] {
                    let mut device = TestDevice::new();
                    let mut decl = [END; 65];
                    for (i, (offset, elem_type, usage)) in
                        [(0, 2, 0), (12, 1, 5), (20, 4, 10)].into_iter().enumerate()
                    {
                        decl[i] = Element {
                            stream: 0,
                            offset,
                            elem_type,
                            method: 0,
                            usage,
                            usage_index: 0,
                        };
                    }
                    let mut req = request(NORMALS);
                    let mut source = vec![
                        ([0., 0., 0.], [0., 0.]),
                        ([2., 0., 0.], [1., 0.]),
                        ([0., 3., 0.], [0., 1.]),
                    ];
                    let (second, expected, mapping) = match case {
                        0 => {
                            req.normal_edge = 0.01;
                            source.push(([0., 0., 1.], [0., 1.]));
                            ([0, 3, 1], [4, 3, 5], [0, 1, 2, 3, 0, 1])
                        }
                        1 => {
                            req.partial_edge = 0.;
                            source.push(([2., 3., 0.], [0., 0.]));
                            ([1, 3, 2], [4, 3, 5], [0, 1, 2, 3, 1, 2])
                        }
                        _ => {
                            req.singular_point = 0.25;
                            source.push(([-2., 0., 0.], [1., 0.]));
                            source.push(([0., -3., 0.], [0., 1.]));
                            ([0, 3, 4], [5, 3, 4], [0, 1, 2, 3, 4, 0])
                        }
                    };
                    let original: Vec<([f32; 3], [f32; 2])> = source;
                    let mut object = null_mut();
                    assert_eq!(
                        D3DXCreateMesh(
                            2,
                            original.len() as u32,
                            0x220 | u32::from(wide),
                            decl.as_ptr(),
                            device.ptr(),
                            &mut object
                        ),
                        S_OK
                    );
                    let owner = Interface::adopt(object).unwrap();
                    let mesh = Mesh(owner.ptr());
                    assert_eq!(mesh.get(8), Ok(24));
                    mesh.with_buffer(BASE_LOCK_VERTEX, 0, |data| {
                        for (i, &(p, uv)) in original.iter().enumerate() {
                            let dst = data.add(24 * i);
                            dst.cast::<[f32; 3]>().write_unaligned(p);
                            dst.add(12).cast::<[f32; 2]>().write_unaligned(uv);
                            dst.add(20)
                                .cast::<u32>()
                                .write_unaligned(0xdead_0000 + i as u32);
                        }
                        Ok(())
                    })
                    .unwrap();
                    let triangles: [[u32; 3]; 2] = [[0, 1, 2], second];
                    mesh.with_buffer(BASE_LOCK_INDEX, 0, |data| {
                        if wide {
                            data.cast::<[[u32; 3]; 2]>().write_unaligned(triangles);
                        } else {
                            data.cast::<[[u16; 3]; 2]>()
                                .write_unaligned(triangles.map(|t| t.map(|v| v as u16)));
                        }
                        Ok(())
                    })
                    .unwrap();
                    let attributes = [37u32, 985];
                    mesh.with_buffer(LOCK_ATTRIBUTES, 0, |data| {
                        data.cast::<[u32; 2]>().write_unaligned(attributes);
                        Ok(())
                    })
                    .unwrap();
                    let links = [u32::MAX, 1, u32::MAX, u32::MAX, u32::MAX, 0];
                    let adjacency = if case == 1 { links.as_ptr() } else { null() };
                    let mut output = 1usize as *mut c_void;
                    let mut map = 1usize as *mut c_void;
                    let call = |output: *mut *mut c_void, map: *mut *mut c_void| {
                        D3DXComputeTangentFrameEx(
                            object,
                            TEXCOORD,
                            0,
                            TANGENT,
                            0,
                            BINORMAL,
                            0,
                            NORMAL,
                            0,
                            req.options as usize,
                            adjacency,
                            (req.partial_edge as f32).to_bits() as usize,
                            (req.singular_point as f32).to_bits() as usize,
                            (req.normal_edge as f32).to_bits() as usize,
                            output,
                            map,
                        )
                    };
                    device.fail.set(27);
                    assert_eq!(call(&mut output, &mut map), E_FAIL);
                    assert!(output.is_null() && map.is_null());
                    assert_eq!((device.live.get(), device.refs()), (3, 2));
                    device.fail.set(0);
                    assert_eq!(call(&mut output, &mut map), S_OK);
                    assert!(!output.is_null() && output != object && !map.is_null());
                    let clone = Interface::adopt(output).unwrap();
                    let target = Mesh(clone.ptr());
                    assert_eq!(
                        (target.get(4), target.get(5), target.get(8)),
                        (Ok(2), Ok(6), Ok(60))
                    );
                    assert_eq!(target.get(9), mesh.get(9));
                    assert_eq!(com_call_slot_raw(map, 4, &[]), Some(24));
                    let mapped = com_call_slot_raw(map, 3, &[]).unwrap() as *const [u32; 6];
                    assert_eq!(mapped.read_unaligned(), mapping);
                    assert_eq!(com_call_release(map), 0);
                    for (m, count, last) in
                        [(mesh, original.len() as u32, second), (target, 6, expected)]
                    {
                        let indices = m
                            .with_buffer(BASE_LOCK_INDEX, READ_ONLY, |data| {
                                read_triangles(data.cast(), 2, count, wide)
                            })
                            .unwrap();
                        assert_eq!(indices, [[0, 1, 2], last]);
                        m.with_buffer(LOCK_ATTRIBUTES, READ_ONLY, |data| {
                            assert_eq!(data.cast::<[u32; 2]>().read_unaligned(), attributes);
                            Ok(())
                        })
                        .unwrap();
                        let stride = m.get(8).unwrap() as usize;
                        m.with_buffer(BASE_LOCK_VERTEX, READ_ONLY, |data| {
                            for i in 0..count as usize {
                                let v = data.add(i * stride);
                                let old = mapping[i] as usize;
                                let (p, uv) = original[old];
                                assert_eq!(v.cast::<[f32; 3]>().read_unaligned(), p);
                                assert_eq!(v.add(12).cast::<[f32; 2]>().read_unaligned(), uv);
                                assert_eq!(
                                    v.add(20).cast::<u32>().read_unaligned(),
                                    0xdead_0000 + old as u32
                                );
                                if m.0 == target.0 {
                                    let (u, w, n) = if i < 3 {
                                        ([1., 0., 0.], [0., 1., 0.], [0., 0., 1.])
                                    } else if case == 0 {
                                        ([1., 0., 0.], [0., 0., 1.], [0., 1., 0.])
                                    } else if case == 1 {
                                        ([0., -1., 0.], [-1., 0., 0.], [0., 0., 1.])
                                    } else {
                                        ([-1., 0., 0.], [0., -1., 0.], [0., 0., 1.])
                                    };
                                    for (offset, axis) in [(24, u), (36, w), (48, n)] {
                                        near(
                                            v.add(offset).cast::<[f32; 3]>().read_unaligned(),
                                            axis,
                                        );
                                    }
                                }
                            }
                            Ok(())
                        })
                        .unwrap();
                    }
                    drop(clone);
                    drop(owner);
                    assert_eq!((device.live.get(), device.refs()), (0, 1));
                }
            }
        }
    }

    #[test]
    fn adjacency_aliases_weld_only_compatible_inputs() {
        unsafe {
            let mut mesh = Fixture::triangle(false);
            mesh.geometry(
                &[
                    ([0., 0., 0.], [0., 0.]),
                    ([2., 0., 0.], [1., 0.]),
                    ([0., 3., 0.], [0., 1.]),
                    ([0., 0., 0.], [0., 0.]),
                    ([0., 0., 1.], [0., 1.]),
                    ([2., 0., 0.], [1., 0.]),
                ],
                &[[0, 1, 2], [3, 4, 5]],
            );
            mesh.representatives = [0, 1, 2, 0, 4, 1];
            let mut links = [1, u32::MAX, u32::MAX, u32::MAX, u32::MAX, 0];
            let mut req = request(IN_PLACE | NORMALS | EQUAL);
            req.texture = OMIT;
            req.outputs = [OMIT, OMIT, (NORMAL, 0)];
            req.normal_edge = -0.5;
            assert_eq!(
                ex(&mut mesh, req, links.as_ptr(), null_mut(), null_mut()),
                S_OK
            );
            let n = std::f32::consts::FRAC_1_SQRT_2;
            for i in [0, 1, 3, 5] {
                near(mesh.get(i, 12), [0., n, n]);
            }
            req.normal_edge = 0.01;
            assert_eq!(
                ex(&mut mesh, req, links.as_ptr(), null_mut(), null_mut()),
                S_OK
            );
            for i in 0..3 {
                near(mesh.get(i, 12), [0., 0., 1.]);
            }
            for i in 3..6 {
                near(mesh.get(i, 12), [0., 1., 0.]);
            }
            let before = mesh.vertices;
            links[0] = u32::MAX;
            assert_eq!(
                ex(&mut mesh, req, links.as_ptr(), null_mut(), null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(mesh.vertices, before);
            mesh.balanced();
        }
    }
}
