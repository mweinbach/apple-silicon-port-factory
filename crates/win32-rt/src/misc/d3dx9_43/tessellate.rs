// SPDX-License-Identifier: LGPL-2.1-or-later
//! CPU high-order surface tessellation. ABI from Wine 12.0-rc2
//! include/{d3dx9mesh.h,d3d9types.h}. The D3DXTessellate* entries have
//! no working implementation in dlls/d3dx9_36. See Microsoft Learn's
//! D3DXTessellate*, D3DRECTPATCH_INFO, D3DTRIPATCH_INFO, D3DBASISTYPE
//! and D3DDECLMETHOD pages for input layout and vertex generation rules.
//!
//! Cubic positions, optional quadratic normals and crease constraints are
//! based on Vlachos et al., "Curved PN Triangles" (2001), sections 3.1–3.4.

use super::image::D3DXERR_INVALIDDATA;
use super::mesh::{Layout, END, MAX_DECLARATION, TYPE_SIZE};
use super::mesh_cpu::{self, reserve, Mesh, BASE_LOCK_INDEX, BASE_LOCK_VERTEX};
use super::mesh_object::{index_bytes, pack, unpack, MAX_BUFFER};
use super::mesh_parts::{device, Geometry};
use super::{adjacency, blob, checked_method, checked_range, D3DERR_INVALIDCALL};
use crate::misc::d3d9::{
    D3DRTYPE_VERTEXBUFFER, D3DVERTEXBUFFER_DESC, D3DVERTEXELEMENT9 as Element,
};
use crate::types::{E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};

type Hr<T = ()> = Result<T, HRESULT>;
type Object = *mut c_void;
type Point = [f64; 3];
const BOUNDARY: u32 = u32::MAX;
const INDEX32: u32 = 1;
const SHARE_VB: u32 = 0x1000;

fn succeeded(hr: HRESULT) -> Hr {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

fn size(n: usize, stride: usize) -> Hr<usize> {
    n.checked_mul(stride)
        .filter(|&v| v <= MAX_BUFFER)
        .ok_or(E_OUTOFMEMORY)
}

pub(super) fn read(elem: Element, vertex: &[u8]) -> Hr<[f64; 4]> {
    let start = elem.offset as usize;
    let end = start
        + *TYPE_SIZE
            .get(elem.elem_type as usize)
            .ok_or(D3DERR_INVALIDCALL)? as usize;
    let values = unpack(
        elem.elem_type,
        vertex.get(start..end).ok_or(D3DERR_INVALIDCALL)?,
    )?;
    if values.iter().any(|x| !x.is_finite()) {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(values.map(f64::from))
}

fn write(elem: Element, vertex: &mut [u8], value: [f64; 4]) -> Hr {
    let start = elem.offset as usize;
    let end = start + TYPE_SIZE[elem.elem_type as usize] as usize;
    let values = value.map(|x| x as f32);
    if values.iter().any(|x| !x.is_finite()) {
        return Err(D3DXERR_INVALIDDATA);
    }
    pack(elem.elem_type, values, &mut vertex[start..end])?;
    // A finite interpolant or derivative can overflow a half precision field.
    if matches!(elem.elem_type, 15 | 16) {
        read(elem, vertex)?;
    }
    Ok(())
}

fn sub(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| a[i] - b[i])
}

fn add_scaled(a: Point, b: Point, t: f64) -> Point {
    std::array::from_fn(|i| a[i] + b[i] * t)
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

fn unit(a: Point) -> Hr<Point> {
    let length = dot(a, a).sqrt();
    if length == 0. || !length.is_finite() {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(a.map(|x| x / length))
}

// A triangular lattice has vertices (row, col), 0 <= col <= row <= n.
// Strip r consists of 2*r+1 alternating triangles starting at face r*r.
pub(super) fn point(row: usize, col: usize) -> usize {
    row * (row + 1) / 2 + col
}

fn up(row: usize, col: usize) -> usize {
    row * row + 2 * col
}

fn boundary_face(n: usize, edge: usize, step: usize) -> usize {
    match edge {
        0 => up(step, 0),
        1 => up(n - 1, step),
        _ => up(n - 1 - step, n - 1 - step),
    }
}

pub(super) fn triangles(
    n: usize,
    mut index: impl FnMut(usize) -> u32,
    mut push: impl FnMut([u32; 3], usize, usize, bool),
) {
    for r in 0..n {
        for c in 0..=r {
            let a = index(point(r, c));
            let b = index(point(r + 1, c));
            let d = index(point(r + 1, c + 1));
            push([a, b, d], r, c, false);
            if c < r {
                push([a, d, index(point(r, c + 1))], r, c, true);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Pair {
    p: Point,
    n: Point,
}

#[derive(Clone, Copy)]
struct Fields {
    position: Element,
    normal: Element,
}

impl Fields {
    fn new(layout: &Layout) -> Hr<Self> {
        let mut position = None;
        let mut normal = None;
        for (i, &e) in layout.attributes().iter().enumerate() {
            let limit = e.offset as usize + TYPE_SIZE[e.elem_type as usize] as usize;
            if e.method != 0
                || layout.attributes()[..i].iter().any(|old| {
                    let old_limit =
                        old.offset as usize + TYPE_SIZE[old.elem_type as usize] as usize;
                    (e.offset as usize) < old_limit && (old.offset as usize) < limit
                })
            {
                return Err(D3DERR_INVALIDCALL);
            }
            let slot = match (e.usage, e.usage_index) {
                (0, 0) => &mut position,
                (3, 0) => &mut normal,
                _ => continue,
            };
            // Must carry at least three components.
            if slot.replace(e).is_some() || !matches!(e.elem_type,2..=5 | 7 | 8 | 10 | 12..=14 | 16)
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        Ok(Self {
            position: position.ok_or(D3DERR_INVALIDCALL)?,
            normal: normal.ok_or(D3DERR_INVALIDCALL)?,
        })
    }

    fn pair(self, vertex: &[u8]) -> Hr<Pair> {
        let [x, y, z, _] = read(self.position, vertex)?;
        let [nx, ny, nz, _] = read(self.normal, vertex)?;
        Ok(Pair {
            p: [x, y, z],
            n: unit([nx, ny, nz])?,
        })
    }
}

fn vertex(g: &Geometry, index: u32) -> &[u8] {
    let offset = g.layout.stride * index as usize;
    &g.vertices[offset..offset + g.layout.stride]
}

// If two faces carry different normals at a shared endpoint, their
// compatible tangent is the projection onto the intersection of the
// two tangent planes. Opposite normals describe the same plane.
fn tangent_control(start: Pair, end: Point, other: Point) -> Point {
    let edge = sub(end, start.p);
    let crease = cross(start.n, other);
    let d = dot(crease, crease);
    let tangent = if d > 0. {
        crease.map(|x| x * dot(edge, crease) / d)
    } else {
        add_scaled(edge, start.n, -dot(edge, start.n))
    };
    add_scaled(start.p, tangent, 1. / 3.)
}

#[derive(Clone, Copy)]
struct Link {
    face: usize,
    edge: usize,
    reuse: bool,
}

struct PN {
    corners: [Pair; 3],
    controls: [[Point; 2]; 3],
    center: Point,
    mid: Option<[Point; 3]>,
    links: [Option<Link>; 3],
}

impl PN {
    fn new(
        src: &Geometry,
        fields: Fields,
        adjacency: &[u32],
        face: usize,
        quadratic: bool,
    ) -> Hr<Self> {
        let ids = src.faces[face];
        let [a, b, c] = ids.map(|i| fields.pair(vertex(src, i)));
        let corners = [a?, b?, c?];
        let mut links = [None; 3];
        let mut creases = [None; 3];
        for edge in 0..3 {
            let next = (edge + 1) % 3;
            let (a, b) = (corners[edge], corners[next]);
            let neighbor = adjacency[face * 3 + edge];
            if neighbor != BOUNDARY {
                let other = neighbor as usize;
                if other == face || other >= src.faces.len() {
                    return Err(D3DERR_INVALIDCALL);
                }
                let mut back = adjacency[other * 3..other * 3 + 3]
                    .iter()
                    .enumerate()
                    .filter(|&(_, &v)| v as usize == face);
                let (rev, _) = back.next().ok_or(D3DERR_INVALIDCALL)?;
                if back.next().is_some() {
                    return Err(D3DERR_INVALIDCALL);
                }
                let i = src.faces[other][(rev + 1) % 3];
                let j = src.faces[other][rev];
                let reuse = i == ids[edge] && j == ids[next];
                if !reuse {
                    let pa = fields.pair(vertex(src, i))?;
                    let pb = fields.pair(vertex(src, j))?;
                    if pa.p != a.p || pb.p != b.p {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    creases[edge] = Some([pa.n, pb.n]);
                }
                links[edge] = Some(Link {
                    face: other,
                    edge: rev,
                    reuse,
                });
            }
        }
        Self::from_pairs(corners, links, creases, quadratic)
    }

    fn from_pairs(
        corners: [Pair; 3],
        links: [Option<Link>; 3],
        creases: [Option<[Point; 2]>; 3],
        quadratic: bool,
    ) -> Hr<Self> {
        let mut controls = [[[0.; 3]; 2]; 3];
        let mut mid = quadratic.then_some([[0.; 3]; 3]);
        let mut center = [0.; 3];
        for edge in 0..3 {
            let (a, b) = (corners[edge], corners[(edge + 1) % 3]);
            let e = sub(b.p, a.p);
            if dot(e, e) == 0. {
                return Err(D3DXERR_INVALIDDATA);
            }
            let adjacent = creases[edge].unwrap_or([a.n, b.n]);
            let first = tangent_control(a, b.p, adjacent[0]);
            let second = tangent_control(b, a.p, adjacent[1]);
            controls[edge] = [first, second];
            // Center = E + (E - V)/2. E averages the six edge controls
            // and V is the triangle centroid.
            center = add_scaled(center, first, 0.25);
            center = add_scaled(center, second, 0.25);
            center = add_scaled(center, a.p, -1. / 6.);
            if let Some(normals) = mid.as_mut() {
                let sum = add_scaled(a.n, b.n, 1.);
                normals[edge] = unit(add_scaled(sum, e, -2. * dot(e, sum) / dot(e, e)))?;
            }
        }
        Ok(Self {
            corners,
            controls,
            center,
            mid,
            links,
        })
    }

    fn evaluate(&self, w: Point) -> Hr<Pair> {
        let mut p = self.center.map(|x| x * 6. * w[0] * w[1] * w[2]);
        let mut n = [0.; 3];
        for i in 0..3 {
            let (a, b) = (w[i], w[(i + 1) % 3]);
            p = add_scaled(p, self.corners[i].p, a * a * a);
            p = add_scaled(p, self.controls[i][0], 3. * a * a * b);
            p = add_scaled(p, self.controls[i][1], 3. * a * b * b);
            if let Some(mid) = &self.mid {
                n = add_scaled(n, self.corners[i].n, a * a);
                n = add_scaled(n, mid[i], 2. * a * b);
            } else {
                n = add_scaled(n, self.corners[i].n, a);
            }
        }
        Ok(Pair { p, n: unit(n)? })
    }

    fn append(&self, src: &Geometry, ids: [u32; 3], w: Point, dst: &mut Vec<u8>) -> Hr<u32> {
        let Pair { p, n } = self.evaluate(w)?;
        let offset = dst.len();
        dst.resize(offset + src.layout.stride, 0);
        for &e in src.layout.attributes() {
            let mut value = [0.; 4];
            for i in 0..3 {
                let attr = read(e, vertex(src, ids[i]))?;
                for j in 0..4 {
                    value[j] += w[i] * attr[j];
                }
            }
            match (e.usage, e.usage_index) {
                (0, 0) => value[..3].copy_from_slice(&p),
                (3, 0) => value[..3].copy_from_slice(&n),
                _ => {}
            }
            write(e, &mut dst[offset..], value)?;
        }
        Ok((offset / src.layout.stride) as u32)
    }

    // Share only edges whose two physical indices agree. UV and normal
    // seams retain separate vertices while still returning reciprocal links.
    fn previous(&self, faces: &[[u32; 3]], n: usize, r: usize, c: usize) -> Option<u32> {
        let (edge, step) = if c == 0 {
            (0, r)
        } else if r == n {
            (1, c)
        } else if c == r {
            (2, n - r)
        } else {
            return None;
        };
        let link = self.links[edge]?;
        if !link.reuse {
            return None;
        }
        let other = link.face * n * n + boundary_face(n, link.edge, n - 1 - step);
        Some(faces.get(other)?[(link.edge + 1) % 3])
    }

    fn neighbors(&self, base: usize, n: usize, r: usize, c: usize, down: bool) -> [u32; 3] {
        let current = base + up(r, c);
        if down {
            return [
                current as u32,
                (current + 2) as u32,
                (base + up(r - 1, c)) as u32,
            ];
        }
        let outer = |edge: usize, step: usize| {
            self.links[edge].map_or(BOUNDARY, |link| {
                (link.face * n * n + boundary_face(n, link.edge, n - 1 - step)) as u32
            })
        };
        [
            if c == 0 {
                outer(0, r)
            } else {
                (current - 1) as u32
            },
            if r + 1 == n {
                outer(1, c)
            } else {
                (base + up(r + 1, c) + 1) as u32
            },
            if c == r {
                outer(2, n - 1 - r)
            } else {
                (current + 1) as u32
            },
        ]
    }
}

unsafe fn n_patches(
    mesh: Mesh,
    adjacency_in: *const u32,
    segments: f32,
    quadratic: bool,
    mesh_out: *mut Object,
    adjacency_out: *mut Object,
) -> Hr {
    checked_range(mesh_out, 1, true)?;
    mesh_out.write_unaligned(null_mut());
    if !adjacency_out.is_null() {
        checked_range(adjacency_out, 1, true)?;
        if (adjacency_out as usize).abs_diff(mesh_out as usize) < size_of::<Object>() {
            return Err(D3DERR_INVALIDCALL);
        }
        adjacency_out.write_unaligned(null_mut());
    }
    let mut patch_faces = 0;
    let mut patch_vertices = 0;
    succeeded(mesh_cpu::tri_patch_size(
        [segments; 3].as_ptr(),
        &mut patch_faces,
        &mut patch_vertices,
    ))?;
    let n = segments as usize;
    let src = Geometry::read(mesh)?;
    let fields = Fields::new(&src.layout)?;
    let nf = src.faces.len();
    let nv = src.vertices.len() / src.layout.stride;
    let out_faces = size(nf, patch_faces as usize)?;
    let adjacent_bytes = size(out_faces, size_of::<[u32; 3]>())?;
    let added = size(nf, patch_vertices as usize - 3)?;
    let out_bytes = size(nv + added, src.layout.stride)?;
    let neighbors = if adjacency_in.is_null() {
        adjacency::by_index(nv, &src.faces)?
    } else {
        checked_range(adjacency_in, 3 * nf, false)?;
        let mut links = reserve(3 * nf)?;
        for i in 0..3 * nf {
            links.push(adjacency_in.add(i).read_unaligned());
        }
        links
    };
    let mut result = Geometry {
        layout: src.layout,
        vertices: reserve(out_bytes)?,
        faces: reserve(out_faces)?,
        attributes: reserve(out_faces)?,
        options: src.options & !SHARE_VB,
    };
    result.vertices.extend_from_slice(&src.vertices);
    let mut adjacency = if adjacency_out.is_null() {
        Vec::new()
    } else {
        reserve(adjacent_bytes)?
    };
    let mut indices = reserve(patch_vertices as usize)?;
    for (face, &ids) in src.faces.iter().enumerate() {
        let patch = PN::new(&src, fields, &neighbors, face, quadratic && n > 1)?;
        indices.clear();
        for r in 0..=n {
            for c in 0..=r {
                let index = if r == 0 {
                    ids[0]
                } else if r == n && c == 0 {
                    ids[1]
                } else if r == n && c == n {
                    ids[2]
                } else if let Some(i) = patch.previous(&result.faces, n, r, c) {
                    i
                } else {
                    let w = [n - r, r - c, c].map(|v| v as f64 / n as f64);
                    patch.append(&src, ids, w, &mut result.vertices)?
                };
                indices.push(index);
            }
        }
        let base = result.faces.len();
        triangles(
            n,
            |i| indices[i],
            |t, r, c, down| {
                result.faces.push(t);
                result.attributes.push(src.attributes[face]);
                if !adjacency_out.is_null() {
                    for index in patch.neighbors(base, n, r, c, down) {
                        adjacency.extend_from_slice(&index.to_le_bytes());
                    }
                }
            },
        );
    }
    if result.vertices.len() / result.layout.stride > u16::MAX as usize
        || out_faces > u16::MAX as usize
    {
        result.options |= INDEX32;
    }
    let output = result.create(device(mesh)?.ptr(), result.options)?;
    checked_range(mesh_out, 1, true)?;
    if !adjacency_out.is_null() {
        checked_range(adjacency_out, 1, true)?;
        adjacency_out.write_unaligned(blob::new(adjacency));
    }
    mesh_out.write_unaligned(output.into_raw());
    Ok(())
}

pub(super) unsafe extern "win64" fn tessellate_npatches(
    mesh: Object,
    adjacency_in: *const u32,
    segments: f32,
    quadratic: i32,
    mesh_out: *mut Object,
    adjacency_out: *mut Object,
) -> HRESULT {
    n_patches(
        Mesh(mesh),
        adjacency_in,
        segments,
        quadratic != 0,
        mesh_out,
        adjacency_out,
    )
    .err()
    .unwrap_or(S_OK)
}

crate::win64_bridge!(fn tessellate_npatches(Object,*const u32,f32,i32,*mut Object,*mut Object) -> HRESULT);

// RT patch input descriptions use a declaration of the control points.
// Multiple methods may refer to the same input bytes. Their output
// elements have distinct offsets generated by D3DXGenerateOutputDecl.
#[derive(Clone, Copy)]
pub(super) struct Declarations {
    pub(super) input: [Element; MAX_DECLARATION],
    pub(super) stride: usize,
    pub(super) output: Layout,
}

impl Declarations {
    unsafe fn read(declaration: *const Element) -> Hr<Self> {
        Self::for_mesh(declaration, false)
    }

    pub(super) unsafe fn for_mesh(declaration: *const Element, npatch: bool) -> Hr<Self> {
        let mut input = [END; MAX_DECLARATION];
        for (i, elem) in input.iter_mut().enumerate() {
            let ptr = declaration.wrapping_add(i);
            checked_range(ptr, 1, false)?;
            *elem = ptr.read_unaligned();
            if elem.stream == 0xff {
                break;
            }
        }
        let mut elements = [END; MAX_DECLARATION];
        succeeded(mesh_cpu::generate_output_decl(
            elements.as_mut_ptr(),
            input.as_ptr(),
        ))?;
        let output = Layout::read(elements.as_ptr())?;
        let mut stride = 0;
        for e in &input[..output.count] {
            if npatch && matches!(e.method, 1..=4) {
                return Err(D3DERR_INVALIDCALL);
            }
            if !npatch && e.method >= 5 {
                log::warn!("D3DX patch tessellation cannot sample a displacement map from an unbound vertex buffer");
                return Err(D3DERR_INVALIDCALL);
            }
            if !matches!(e.method, 4 | 6) {
                stride = stride.max(e.offset as usize + TYPE_SIZE[e.elem_type as usize] as usize);
            }
        }
        if stride == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Self {
            input,
            stride,
            output,
        })
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Triangle,
    Rectangle { basis: u32, width: usize },
}

struct Polynomial {
    shape: Shape,
    degree: usize,
}

struct Patch {
    surface: Polynomial,
    first: usize,
    pitch: usize,
    columns: usize,
    rows: usize,
    u: usize,
    v: usize,
    vertices: usize,
    faces: usize,
}

impl Patch {
    unsafe fn rectangle(segments: *const f32, info: *const u32) -> Hr<Self> {
        checked_range(info, 7, false)?;
        let [x, y, width, height, stride, basis, degree] = info.cast::<[u32; 7]>().read_unaligned();
        if !matches!(degree, 1 | 3 | 5)
            || width != height
            || width <= degree
            || width > stride
            || x > stride - width
            || !match basis {
                0 => width == degree + 1,
                1 => true,
                2 => degree == 3,
                _ => false,
            }
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let (mut faces, mut vertices) = (0, 0);
        succeeded(mesh_cpu::rect_patch_size(
            segments,
            &mut faces,
            &mut vertices,
        ))?;
        let first = (y as usize) * (stride as usize) + x as usize;
        Ok(Self {
            surface: Polynomial {
                shape: Shape::Rectangle {
                    basis,
                    width: width as usize,
                },
                degree: degree as usize,
            },
            first,
            pitch: stride as usize,
            columns: width as usize,
            rows: height as usize,
            u: segments.read_unaligned() as usize,
            v: segments.add(1).read_unaligned() as usize,
            vertices: vertices as usize,
            faces: faces as usize,
        })
    }

    unsafe fn triangle(segments: *const f32, info: *const u32) -> Hr<Self> {
        checked_range(info, 4, false)?;
        let [start, count, basis, degree] = info.cast::<[u32; 4]>().read_unaligned();
        if basis != 0 || !matches!(degree, 1 | 3 | 5) || count != (degree + 1) * (degree + 2) / 2 {
            return Err(D3DERR_INVALIDCALL);
        }
        let (mut faces, mut vertices) = (0, 0);
        succeeded(mesh_cpu::tri_patch_size(
            segments,
            &mut faces,
            &mut vertices,
        ))?;
        let n = segments.read_unaligned() as usize;
        Ok(Self {
            surface: Polynomial {
                shape: Shape::Triangle,
                degree: degree as usize,
            },
            first: start as usize,
            pitch: count as usize,
            columns: count as usize,
            rows: 1,
            u: n,
            v: n,
            vertices: vertices as usize,
            faces: faces as usize,
        })
    }

    // IDirect3DVertexBuffer9::GetDesc, Lock, Unlock. Acquire exactly the
    // byte interval spanning the controls, omit row padding from the copy,
    // and release before calling any methods on the destination mesh.
    unsafe fn controls(&self, buffer: Object, stride: usize) -> Hr<Vec<u8>> {
        let offset = self.first.checked_mul(stride).ok_or(D3DERR_INVALIDCALL)?;
        let span = ((self.rows - 1) * self.pitch + self.columns)
            .checked_mul(stride)
            .ok_or(D3DERR_INVALIDCALL)?;
        let end = offset.checked_add(span).ok_or(D3DERR_INVALIDCALL)?;
        if end > u32::MAX as usize {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut desc = D3DVERTEXBUFFER_DESC::default();
        let get = checked_method(buffer, 13)?;
        succeeded(crate::call_guest8(
            get,
            buffer as u64,
            addr_of_mut!(desc) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT)?;
        if desc.res_type != D3DRTYPE_VERTEXBUFFER || end > desc.size as usize {
            return Err(D3DERR_INVALIDCALL);
        }
        let row_bytes = self.columns * stride;
        let count = size(self.rows, row_bytes)?;
        let mut data = reserve(count)?;
        let lock = checked_method(buffer, 11)?;
        let unlock = checked_method(buffer, 12)?;
        let mut src = null_mut::<u8>();
        succeeded(crate::call_guest8(
            lock,
            buffer as u64,
            offset as u64,
            span as u64,
            addr_of_mut!(src) as u64,
            0x10,
            0,
            0,
            0,
        ) as HRESULT)?;
        let result = checked_range(src, span, false);
        if result.is_ok() {
            data.resize(count, 0u8);
            for (row, dst) in data.chunks_exact_mut(row_bytes).enumerate() {
                std::ptr::copy(
                    src.add(row * self.pitch * stride),
                    dst.as_mut_ptr(),
                    row_bytes,
                );
            }
        }
        let hr = crate::call_guest8(unlock, buffer as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
        result?;
        succeeded(hr)?;
        Ok(data)
    }
}
impl Polynomial {
    fn weights(&self, u: f64, v: f64) -> ([Weight; 36], usize) {
        let mut weights = [Weight::default(); 36];
        let d = self.degree;
        match self.shape {
            Shape::Rectangle { basis, width } => {
                let (x, ux) = axis(basis, d, width, u);
                let (y, vy) = axis(basis, d, width, v);
                for (i, &(a, da)) in ux[..=d].iter().enumerate() {
                    for (j, &(b, db)) in vy[..=d].iter().enumerate() {
                        weights[j * (d + 1) + i] = Weight {
                            index: (y + j) * width + x + i,
                            value: a * b,
                            du: da * b,
                            dv: a * db,
                        };
                    }
                }
                (weights, (d + 1) * (d + 1))
            }
            Shape::Triangle => {
                // Controls are ordered by rows of 1, 2, ... d+1 points.
                // Differentiate the barycentric Bernstein polynomials as
                // differences between neighboring degree d-1 basis values.
                let w = 1. - u - v;
                let value = |d: usize, r: usize, c: usize| {
                    BINOMIAL[d][r]
                        * BINOMIAL[r][c]
                        * w.powi((d - r) as i32)
                        * u.powi((r - c) as i32)
                        * v.powi(c as i32)
                };
                for r in 0..=d {
                    for c in 0..=r {
                        let index = point(r, c);
                        let common = if r < d { value(d - 1, r, c) } else { 0. };
                        let lower_u = if r > c { value(d - 1, r - 1, c) } else { 0. };
                        let lower_v = if c > 0 {
                            value(d - 1, r - 1, c - 1)
                        } else {
                            0.
                        };
                        weights[index] = Weight {
                            index,
                            value: value(d, r, c),
                            du: d as f64 * (lower_u - common),
                            dv: d as f64 * (lower_v - common),
                        };
                    }
                }
                (weights, point(d + 1, 0))
            }
        }
    }

    fn sample(&self, decl: &Declarations, data: &[u8], u: f64, v: f64, dst: &mut [u8]) -> Hr {
        let (weights, count) = self.weights(u, v);
        for (&source, &out) in decl.input.iter().zip(decl.output.attributes()) {
            if source.method == 4 {
                write(out, dst, [u, v, 0., 1.])?;
                continue;
            }
            let mut value = [0.; 4];
            let mut du = [0.; 3];
            let mut dv = [0.; 3];
            for w in &weights[..count] {
                let start = w.index * decl.stride;
                let components = read(source, &data[start..start + decl.stride])?;
                if source.method == 0 {
                    for i in 0..4 {
                        value[i] += components[i] * w.value;
                    }
                } else {
                    for i in 0..3 {
                        du[i] += components[i] * w.du;
                        dv[i] += components[i] * w.dv;
                    }
                }
            }
            match source.method {
                1 => value[..3].copy_from_slice(&du),
                2 => value[..3].copy_from_slice(&dv),
                3 => value[..3].copy_from_slice(&cross(du, dv)),
                _ => {}
            }
            write(out, dst, value)?;
        }
        Ok(())
    }
}
impl Patch {
    fn generate(&self, decl: &Declarations, data: &[u8], options: u32) -> Hr<(Vec<u8>, Vec<u8>)> {
        let stride = decl.output.stride;
        let len = size(self.vertices, stride)?;
        let mut vertices = reserve(len)?;
        vertices.resize(len, 0u8);
        let mut faces = reserve(self.faces)?;
        let mut emit = |index: usize, x: usize, y: usize| {
            let u = x as f64 / self.u as f64;
            let v = y as f64 / self.v as f64;
            self.surface
                .sample(
                    decl,
                    data,
                    u,
                    v,
                    &mut vertices[index * stride..(index + 1) * stride],
                )
                .map_err(|hr| {
                    if hr == D3DXERR_INVALIDDATA {
                        D3DERR_INVALIDCALL
                    } else {
                        hr
                    }
                })
        };
        match self.surface.shape {
            Shape::Rectangle { .. } => {
                let pitch = self.u + 1;
                for y in 0..=self.v {
                    for x in 0..=self.u {
                        let index = y * pitch + x;
                        emit(index, x, y)?;
                        if x < self.u && y < self.v {
                            let (a, c) = (index as u32, (index + pitch) as u32);
                            faces.push([a, a + 1, c]);
                            faces.push([a + 1, c + 1, c]);
                        }
                    }
                }
            }
            Shape::Triangle => {
                for r in 0..=self.u {
                    for c in 0..=r {
                        emit(point(r, c), r - c, c)?;
                    }
                }
                triangles(self.u, |i| i as u32, |t, _, _, _| faces.push(t));
            }
        }
        Ok((vertices, index_bytes(&faces, options)?))
    }

    unsafe fn tessellate(&self, buffer: Object, decl: *const Element, target: Mesh) -> Hr {
        let decl = Declarations::read(decl)?;
        size(self.faces, size_of::<[u32; 3]>())?;
        size(self.vertices, decl.output.stride)?;
        let options = target.get(9)?;
        if (target.get(4)? as usize) < self.faces
            || (target.get(5)? as usize) < self.vertices
            || target.get(8)? as usize != decl.output.stride
            || target.declaration(false)? != decl.output.elements
            || (options & INDEX32 == 0 && self.vertices > u16::MAX as usize + 1)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let data = self.controls(buffer, decl.stride)?;
        let (vertices, indices) = self.generate(&decl, &data, options)?;
        // Acquire both buffers and recheck both guest ranges before the
        // first write. Leave attributes and unused trailing records intact.
        target.with_buffer(BASE_LOCK_VERTEX, 0, |v| {
            target.with_buffer(BASE_LOCK_INDEX, 0, |i| {
                checked_range(v, vertices.len(), true)?;
                checked_range(i, indices.len(), true)?;
                if (v as usize) < (i as usize) + indices.len()
                    && (i as usize) < (v as usize) + vertices.len()
                {
                    return Err(D3DERR_INVALIDCALL);
                }
                std::ptr::copy(vertices.as_ptr(), v, vertices.len());
                std::ptr::copy(indices.as_ptr(), i, indices.len());
                Ok(())
            })
        })
    }
}

#[derive(Default, Clone, Copy)]
struct Weight {
    index: usize,
    value: f64,
    du: f64,
    dv: f64,
}

const BINOMIAL: [[f64; 6]; 6] = [
    [1., 0., 0., 0., 0., 0.],
    [1., 1., 0., 0., 0., 0.],
    [1., 2., 1., 0., 0., 0.],
    [1., 3., 3., 1., 0., 0.],
    [1., 4., 6., 4., 1., 0.],
    [1., 5., 10., 10., 5., 1.],
];

// Value and derivative for each active control along one parameter axis.
// Multi-span splines cover the entire [0,1] domain, including u=1.
fn axis(basis: u32, d: usize, width: usize, u: f64) -> (usize, [(f64, f64); 6]) {
    let mut result = [(0., 0.); 6];
    if basis == 0 {
        let value =
            |n: usize, i: usize| BINOMIAL[n][i] * u.powi(i as i32) * (1. - u).powi((n - i) as i32);
        for (i, sample) in result[..=d].iter_mut().enumerate() {
            let left = if i > 0 { value(d - 1, i - 1) } else { 0. };
            let right = if i < d { value(d - 1, i) } else { 0. };
            *sample = (value(d, i), d as f64 * (left - right));
        }
        return (0, result);
    }
    let spans = width - d;
    let x = u * spans as f64;
    let start = (x as usize).min(spans - 1);
    let t = x - start as f64;
    if basis == 1 {
        // Cox–de Boor recurrence on uniform, non-clamped knots. Ascending
        // indices allow both adjacent lower-degree terms to be read in place.
        result[d].0 = 1.;
        for order in 1..=d {
            for i in d - order..=d {
                let a = result[i].0;
                let b = if i < d { result[i + 1].0 } else { 0. };
                let distance = (d - i) as f64 + t;
                result[i] = (
                    (distance * a + (order as f64 + 1. - distance) * b) / order as f64,
                    (a - b) * spans as f64,
                );
            }
        }
    } else {
        // Uniform cubic Catmull-Rom between the middle two controls.
        let t2 = t * t;
        let t3 = t2 * t;
        let scale = 0.5 * spans as f64;
        result[0] = (0.5 * (-t + 2. * t2 - t3), scale * (-1. + 4. * t - 3. * t2));
        result[1] = (0.5 * (2. - 5. * t2 + 3. * t3), scale * (-10. * t + 9. * t2));
        result[2] = (
            0.5 * (t + 4. * t2 - 3. * t3),
            scale * (1. + 8. * t - 9. * t2),
        );
        result[3] = (0.5 * (-t2 + t3), scale * (-2. * t + 3. * t2));
    }
    (start, result)
}

pub unsafe extern "win64" fn D3DXTessellateRectPatch(
    buffer: Object,
    segments: *const f32,
    declaration: *const Element,
    info: *const u32,
    target: Object,
) -> HRESULT {
    Patch::rectangle(segments, info)
        .and_then(|p| p.tessellate(buffer, declaration, Mesh(target)))
        .err()
        .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DXTessellateTriPatch(
    buffer: Object,
    segments: *const f32,
    declaration: *const Element,
    info: *const u32,
    target: Object,
) -> HRESULT {
    Patch::triangle(segments, info)
        .and_then(|p| p.tessellate(buffer, declaration, Mesh(target)))
        .err()
        .unwrap_or(S_OK)
}

// ID3DXPatchMesh stores indices into an arbitrary control net. The object
// gathers one patch's records in canonical order before calling this sampler.
// D3DXPATCHINFO permits degree two even though standalone RT-patch calls do
// not. The same polynomial evaluators work for both representations.
pub(super) struct Sampler<'a> {
    desc: &'a Declarations,
    data: &'a [u8],
    surface: Surface,
}

enum Surface {
    Polynomial(Polynomial),
    Curved(PN),
}

impl<'a> Sampler<'a> {
    pub(super) fn new(
        [kind, d, basis]: [u32; 3],
        desc: &'a Declarations,
        layout: &Layout,
        data: &'a [u8],
        creases: [Option<[[f64; 3]; 2]>; 3],
    ) -> Hr<Self> {
        if !matches!(d, 2 | 3 | 5) {
            return Err(D3DERR_INVALIDCALL);
        }
        let degree = d as usize;
        let width = degree + 1;
        let surface = if kind == 3 {
            if data.len() != 3 * desc.stride || desc.stride != layout.stride {
                return Err(D3DERR_INVALIDCALL);
            }
            let fields = Fields::new(layout)?;
            let [a, b, c] =
                [0, 1, 2].map(|i| fields.pair(&data[i * desc.stride..(i + 1) * desc.stride]));
            Surface::Curved(PN::from_pairs([a?, b?, c?], [None; 3], creases, true)?)
        } else {
            let (shape, count) = match kind {
                1 => (Shape::Rectangle { basis, width }, width * width),
                2 => (Shape::Triangle, width * (width + 1) / 2),
                _ => return Err(D3DERR_INVALIDCALL),
            };
            if data.len() != count * desc.stride {
                return Err(D3DERR_INVALIDCALL);
            }
            Surface::Polynomial(Polynomial { shape, degree })
        };
        Ok(Self {
            desc,
            data,
            surface,
        })
    }

    pub(super) fn sample(
        &self,
        [u, v]: [f64; 2],
        dst: &mut [u8],
        lookup: impl Fn(Option<[f64; 2]>) -> Hr<f64>,
    ) -> Hr {
        if dst.len() != self.desc.output.stride {
            return Err(D3DERR_INVALIDCALL);
        }
        let w = [1. - u - v, u, v];
        let Pair { p, n } = match &self.surface {
            Surface::Polynomial(patch) => return patch.sample(self.desc, self.data, u, v, dst),
            Surface::Curved(pn) => pn.evaluate(w)?,
        };
        for (&input, &out) in self.desc.input.iter().zip(self.desc.output.attributes()) {
            let mut value = [0.; 4];
            if input.method != 6 {
                for (i, &weight) in w.iter().enumerate() {
                    let components = read(
                        input,
                        &self.data[i * self.desc.stride..(i + 1) * self.desc.stride],
                    )?;
                    for j in 0..4 {
                        value[j] += weight * components[j];
                    }
                }
            }
            match (input.method, input.usage, input.usage_index) {
                (0, 0, 0) => value[..3].copy_from_slice(&p),
                (0, 3, 0) => value[..3].copy_from_slice(&n),
                (5, _, _) => value[0] = lookup(Some([value[0], value[1]]))?,
                (6, _, _) => value[0] = lookup(None)?,
                _ => {}
            }
            write(out, dst, value)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::mesh_object::{tests::TestDevice, Interface};
    use super::*;
    use crate::com::{com_call_slot_raw, register_vtable_once};
    use crate::types::E_FAIL;
    use std::ptr::null;
    use std::sync::OnceLock;

    #[test]
    fn tessellate_bindings_match_each_version() {
        for version in 24..=43 {
            let dll = format!("d3dx9_{version}.dll");
            for (name, entry) in [
                (
                    "D3DXTessellateNPatches",
                    crate::bridge_entry!(tessellate_npatches),
                ),
                (
                    "D3DXTessellateRectPatch",
                    D3DXTessellateRectPatch as *const (),
                ),
                (
                    "D3DXTessellateTriPatch",
                    D3DXTessellateTriPatch as *const (),
                ),
            ] {
                assert_eq!(crate::lookup(&dll, name), Some(entry), "{dll}!{name}");
            }
        }
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 2e-6, "{a} != {b}");
    }

    fn components(g: &Geometry, index: u32, field: usize, expected: &[f64]) {
        let value = read(g.layout.elements[field], vertex(g, index)).unwrap();
        for (&x, &y) in value.iter().zip(expected) {
            close(x, y);
        }
    }

    fn bytes<const N: usize>(records: &[[f32; N]]) -> Vec<u8> {
        records
            .iter()
            .flatten()
            .flat_map(|x| x.to_le_bytes())
            .collect()
    }

    unsafe fn planar(device: &mut TestDevice) -> Interface {
        let geometry = Geometry {
            layout: Layout::from_fvf(0x112).unwrap(),
            vertices: bytes(&[
                [0., 0., 0., 0., 0., 1., 0., 0.],
                [1., 0., 0., 0., 0., 1., 1., 0.],
                [0., 1., 0., 0., 0., 1., 0., 1.],
                [1., 1., 0., 0., 0., 1., 1., 1.],
            ]),
            faces: vec![[0, 1, 2], [2, 1, 3]],
            attributes: vec![7, 11],
            options: 0x110,
        };
        geometry.create(device.ptr(), geometry.options).unwrap()
    }

    unsafe fn adjacency_words(out: Object, faces: usize) -> Vec<u32> {
        let buffer = Interface::adopt(out).unwrap();
        let n = com_call_slot_raw(buffer.ptr(), 4, &[]).unwrap() as usize;
        let p = com_call_slot_raw(buffer.ptr(), 3, &[]).unwrap() as *const u32;
        assert_eq!(n, faces * 12);
        (0..faces * 3).map(|i| p.add(i).read_unaligned()).collect()
    }

    #[test]
    fn pn_bridge_reuses_shared_edges_and_preserves_attributes() {
        unsafe {
            let mut device = TestDevice::new();
            let src = planar(&mut device);
            let mut raw = [0xa5u8; 19];
            let out = raw.as_mut_ptr().add(1).cast::<Object>();
            let links = out.add(1);
            #[cfg(target_arch = "aarch64")]
            let hr = tessellate_npatches::bridge(
                src.ptr() as u64,
                0,
                0xa55a,
                0x1_0000_0001,
                out as u64,
                links as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                6.,
                7.,
                f64::from_bits(0x1234_5678_0000_0000 | 3f32.to_bits() as u64),
                9.,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let hr = tessellate_npatches(src.ptr(), null(), 3., 1, out, links);
            assert_eq!(hr, S_OK);
            assert_eq!((raw[0], raw[17], raw[18]), (0xa5, 0xa5, 0xa5));
            let result = Interface::adopt(out.read_unaligned()).unwrap();
            let geometry = Geometry::read(Mesh(result.ptr())).unwrap();
            assert_eq!(geometry.faces.len(), 18);
            assert_eq!(geometry.vertices.len(), 16 * 32);
            assert_eq!(geometry.attributes, [vec![7; 9], vec![11; 9]].concat());
            for i in 0..16 {
                let [x, y, z, _] = read(geometry.layout.elements[0], vertex(&geometry, i)).unwrap();
                close(z, 0.);
                components(&geometry, i, 1, &[0., 0., 1.]);
                components(&geometry, i, 2, &[x, y]);
            }
            let returned = adjacency_words(links.read_unaligned(), 18);
            assert_eq!(returned, adjacency::by_index(16, &geometry.faces).unwrap());
            assert_eq!(returned.iter().filter(|&&v| v == BOUNDARY).count(), 12);
            drop(result);
            drop(src);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn pn_curve_and_normal_interpolation_match_edge_coefficients() {
        unsafe {
            let mut device = TestDevice::new();
            let src = Geometry {
                layout: Layout::from_fvf(0x12).unwrap(),
                vertices: bytes(&[
                    [0., 0., 0., 0., 0., 1.],
                    [1., 0., 0., 1., 0., 1.],
                    [0., 1., 0., 0., 0., 1.],
                ]),
                faces: vec![[0, 1, 2]],
                attributes: vec![5],
                options: 0x111,
            }
            .create(device.ptr(), 0x111)
            .unwrap();
            for quadratic in [0, 1] {
                let mut out = null_mut();
                assert_eq!(
                    tessellate_npatches(src.ptr(), null(), 2., quadratic, &mut out, null_mut()),
                    S_OK
                );
                let mesh = Interface::adopt(out).unwrap();
                let g = Geometry::read(Mesh(mesh.ptr())).unwrap();
                assert_eq!(g.options, 0x111);
                assert_eq!(g.faces, [[0, 3, 4], [3, 1, 5], [3, 5, 4], [4, 5, 2]]);
                // Edge controls (1/3,0,0), (5/6,0,1/6).
                components(&g, 3, 0, &[9. / 16., 0., 1. / 16.]);
                let q = std::f64::consts::FRAC_1_SQRT_2;
                let t = std::f64::consts::FRAC_PI_8;
                let expected = if quadratic == 0 {
                    [t.sin(), 0., t.cos()]
                } else {
                    unit([q - 2. * t.sin(), 0., 1. + q + 2. * t.cos()]).unwrap()
                };
                components(&g, 3, 1, &expected);
            }
            drop(src);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn explicit_seams_keep_distinct_normals_and_reciprocal_links() {
        unsafe {
            let mut device = TestDevice::new();
            let src = Geometry {
                layout: Layout::from_fvf(0x12).unwrap(),
                vertices: bytes(&[
                    [0., 0., 0., 0., 0., 1.],
                    [1., 0., 0., 0., 0., 1.],
                    [0., 1., 0., 0., 0., 1.],
                    [0., 1., 0., 1., 0., 0.],
                    [1., 0., 0., 1., 0., 0.],
                    [1., 1., 0., 1., 0., 0.],
                ]),
                faces: vec![[0, 1, 2], [3, 4, 5]],
                attributes: vec![0, 1],
                options: 0x110,
            }
            .create(device.ptr(), 0x110)
            .unwrap();
            let mut adjacent = [0xffu8; 26];
            let p = adjacent.as_mut_ptr().add(1).cast::<u32>();
            p.add(1).write_unaligned(1);
            p.add(3).write_unaligned(0);
            let mut out = null_mut();
            let mut adjacency = null_mut();
            assert_eq!(
                tessellate_npatches(src.ptr(), p, 3., 0, &mut out, &mut adjacency),
                S_OK
            );
            let mesh = Interface::adopt(out).unwrap();
            let g = Geometry::read(Mesh(mesh.ptr())).unwrap();
            let words = adjacency_words(adjacency, 18);
            assert_eq!(g.vertices.len(), 20 * 24);
            for t in 0..3 {
                let left = boundary_face(3, 1, t);
                let right = 9 + boundary_face(3, 0, 2 - t);
                assert_eq!(words[3 * left + 1], right as u32);
                assert_eq!(words[3 * right], left as u32);
                let a = g.faces[left][1];
                let b = g.faces[right][1];
                assert_ne!(a, b);
                assert_eq!(&vertex(&g, a)[..12], &vertex(&g, b)[..12]);
                components(&g, a, 1, &[0., 0., 1.]);
                components(&g, b, 1, &[1., 0., 0.]);
            }
            drop(mesh);
            drop(src);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn pn_bad_topology_invalid_outputs_and_device_errors_do_not_publish() {
        unsafe {
            let mut device = TestDevice::new();
            let src = planar(&mut device);
            let before = (device.refs(), device.live.get());
            let mut out = null_mut();
            let mut adj = null_mut();
            for (n, links, hr) in [
                (1.5, null(), D3DERR_INVALIDCALL),
                (0., null(), D3DERR_INVALIDCALL),
                (f32::INFINITY, null(), D3DERR_INVALIDCALL),
                (65535., null(), E_OUTOFMEMORY),
                (
                    2.,
                    [BOUNDARY, 1, BOUNDARY, BOUNDARY, BOUNDARY, BOUNDARY].as_ptr(),
                    D3DERR_INVALIDCALL,
                ),
                (
                    2.,
                    [1, BOUNDARY, BOUNDARY, 0, BOUNDARY, BOUNDARY].as_ptr(),
                    D3DERR_INVALIDCALL,
                ),
                (
                    2.,
                    [BOUNDARY, 2, BOUNDARY, 0, BOUNDARY, BOUNDARY].as_ptr(),
                    D3DERR_INVALIDCALL,
                ),
            ] {
                let (mut a, mut b) = (1usize as Object, 1usize as Object);
                assert_eq!(
                    tessellate_npatches(src.ptr(), links, n, 0, &mut a, &mut b),
                    hr
                );
                assert!(a.is_null() && b.is_null());
            }
            let same = addr_of_mut!(out);
            assert_eq!(
                tessellate_npatches(src.ptr(), null(), 2., 0, same, same),
                D3DERR_INVALIDCALL
            );
            for slot in [26, 27, 86] {
                device.fail.set(slot);
                assert_eq!(
                    tessellate_npatches(src.ptr(), null(), 3., 0, &mut out, &mut adj),
                    E_FAIL
                );
                assert!(out.is_null() && adj.is_null());
                assert_eq!((device.refs(), device.live.get()), before);
            }
            device.fail.set(0);
            Mesh(src.ptr())
                .with_buffer(BASE_LOCK_VERTEX, 0, |p| {
                    p.cast::<f32>().write_unaligned(f32::NAN);
                    Ok(())
                })
                .unwrap();
            assert_eq!(
                tessellate_npatches(src.ptr(), null(), 2., 1, &mut out, &mut adj),
                D3DXERR_INVALIDDATA
            );
            assert!(out.is_null() && adj.is_null());
            drop(src);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[repr(C)]
    struct Buffer {
        table: *const usize,
        data: Vec<u8>,
        locked: bool,
        bad_data: bool,
        fail: u32,
        locks: u32,
        unlocks: u32,
        range: (u32, u32),
    }

    unsafe extern "win64" fn describe(
        buffer: *const Buffer,
        desc: *mut D3DVERTEXBUFFER_DESC,
    ) -> HRESULT {
        let b = &*buffer;
        if b.fail == 13 {
            return E_FAIL;
        }
        desc.write_unaligned(D3DVERTEXBUFFER_DESC {
            res_type: D3DRTYPE_VERTEXBUFFER,
            size: (b.data.len() - 1) as u32,
            ..Default::default()
        });
        S_OK
    }

    unsafe extern "win64" fn lock(
        buffer: *mut Buffer,
        offset: u32,
        count: u32,
        bits: *mut *mut u8,
        flags: u32,
    ) -> HRESULT {
        let b = &mut *buffer;
        if b.fail == 11
            || b.locked
            || flags != 0x10
            || offset as usize + count as usize >= b.data.len()
        {
            return E_FAIL;
        }
        b.locked = true;
        b.locks += 1;
        b.range = (offset, count);
        bits.write_unaligned(if b.bad_data {
            null_mut()
        } else {
            b.data.as_mut_ptr().add(1 + offset as usize)
        });
        S_OK
    }

    unsafe extern "win64" fn unlock(buffer: *mut Buffer) -> HRESULT {
        let b = &mut *buffer;
        b.unlocks += 1;
        if !std::mem::take(&mut b.locked) || b.fail == 12 {
            E_FAIL
        } else {
            S_OK
        }
    }

    impl Buffer {
        fn new(bytes: &[u8]) -> Self {
            static TABLE: OnceLock<[usize; 14]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                let mut vt = [0; 14];
                vt[11] = lock as *const () as usize;
                vt[12] = unlock as *const () as usize;
                vt[13] = describe as *const () as usize;
                vt
            });
            let mut data = vec![0xa5];
            data.extend_from_slice(bytes);
            Self {
                table,
                data,
                locked: false,
                bad_data: false,
                fail: 0,
                locks: 0,
                unlocks: 0,
                range: (0, 0),
            }
        }
        fn ptr(&mut self) -> Object {
            (self as *mut Self).cast()
        }
    }

    fn derivatives() -> [Element; 6] {
        let position = Element {
            elem_type: 2,
            ..Default::default()
        };
        [
            position,
            Element {
                usage: 6,
                method: 1,
                ..position
            },
            Element {
                usage: 7,
                method: 2,
                ..position
            },
            Element {
                usage: 3,
                method: 3,
                ..position
            },
            Element {
                usage: 5,
                method: 4,
                elem_type: 17,
                ..position
            },
            END,
        ]
    }

    unsafe fn destination(
        device: &mut TestDevice,
        input: *const Element,
        faces: usize,
        points: usize,
        options: u32,
    ) -> Interface {
        let layout = Declarations::read(input).unwrap().output;
        Geometry {
            layout,
            vertices: vec![0x55; points * layout.stride],
            faces: vec![[0, 1, 2]; faces],
            attributes: vec![9; faces],
            options,
        }
        .create(device.ptr(), options)
        .unwrap()
    }

    #[test]
    fn rectangle_uses_vertex_stride_emits_derivatives_and_keeps_unwritten_records() {
        unsafe {
            let mut device = TestDevice::new();
            let mut declaration = derivatives().to_vec();
            declaration.insert(
                5,
                Element {
                    offset: 12,
                    elem_type: 4,
                    usage: 10,
                    ..Default::default()
                },
            );
            let mut control = [0xcc; 11 * 16];
            for (i, p, color) in [
                (5, [2., 1., 3.], 0xff00_0000u32),
                (6, [4., 1., 3.], 0xffff_0000),
                (9, [2., 4., 3.], 0xff00_ff00),
                (10, [4., 4., 6.], 0xff00_00ff),
            ] {
                control[i * 16..i * 16 + 12].copy_from_slice(&bytes(&[p]));
                control[i * 16 + 12..i * 16 + 16].copy_from_slice(&color.to_le_bytes());
            }
            let mut buffer = Buffer::new(&control);
            let mut input = [0u8; size_of::<Element>() * 7 + 1];
            let decl = input.as_mut_ptr().add(1).cast::<Element>();
            for (i, &e) in declaration.iter().enumerate() {
                decl.add(i).write_unaligned(e);
            }
            let mesh = destination(&mut device, decl, 9, 10, 0x110);
            let mut arguments = [0u8; 1 + 16 + 28];
            let segments = arguments.as_mut_ptr().add(1).cast::<f32>();
            let info = segments.add(4).cast::<u32>();
            segments.cast::<[f32; 4]>().write_unaligned([2.; 4]);
            info.cast::<[u32; 7]>()
                .write_unaligned([1, 1, 2, 2, 4, 0, 1]);
            assert_eq!(
                D3DXTessellateRectPatch(buffer.ptr(), segments, decl, info, mesh.ptr()),
                S_OK
            );
            assert_eq!(
                (buffer.locks, buffer.unlocks, buffer.range),
                (1, 1, (5 * 16, 6 * 16))
            );
            let g = Geometry::read(Mesh(mesh.ptr())).unwrap();
            assert_eq!(
                g.faces,
                [
                    [0, 1, 3],
                    [1, 4, 3],
                    [1, 2, 4],
                    [2, 5, 4],
                    [3, 4, 6],
                    [4, 7, 6],
                    [4, 5, 7],
                    [5, 8, 7],
                    [0, 1, 2]
                ]
            );
            assert_eq!(g.attributes, vec![9; 9]);
            components(&g, 4, 0, &[3., 2.5, 3.75]);
            components(&g, 4, 1, &[2., 0., 1.5]);
            components(&g, 4, 2, &[0., 3., 1.5]);
            components(&g, 4, 3, &[-4.5, -3., 6.]);
            components(&g, 4, 4, &[0.5, 0.5]);
            assert_eq!(&vertex(&g, 4)[56..], &[64, 64, 64, 255]);
            assert_eq!(vertex(&g, 9), &[0x55; 60]);
            drop(mesh);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn cubic_and_quintic_triangles_reproduce_barycentric_polynomial() {
        unsafe {
            let mut device = TestDevice::new();
            let input = derivatives();
            let mesh = destination(&mut device, input.as_ptr(), 9, 10, 0x111);
            for degree in [1u32, 3, 5] {
                // Degree-elevated controls of P=(u,v,u*v). For a linear
                // patch, z=0 and its two derivatives are zero.
                let mut points = vec![[f32::NAN; 3]];
                let d = degree as f32;
                for r in 0..=degree {
                    for c in 0..=r {
                        let z = if degree == 1 {
                            0.
                        } else {
                            (c * (r - c)) as f32 / (d * (d - 1.))
                        };
                        points.push([(r - c) as f32 / d, c as f32 / d, z]);
                    }
                }
                let mut buffer = Buffer::new(&bytes(&points));
                let info = [1, points.len() as u32 - 1, 0, degree];
                assert_eq!(
                    D3DXTessellateTriPatch(
                        buffer.ptr(),
                        [3.; 3].as_ptr(),
                        input.as_ptr(),
                        info.as_ptr(),
                        mesh.ptr()
                    ),
                    S_OK
                );
                let g = Geometry::read(Mesh(mesh.ptr())).unwrap();
                assert_eq!(
                    g.faces,
                    [
                        [0, 1, 2],
                        [1, 3, 4],
                        [1, 4, 2],
                        [2, 4, 5],
                        [3, 6, 7],
                        [3, 7, 4],
                        [4, 7, 8],
                        [4, 8, 5],
                        [5, 8, 9]
                    ]
                );
                assert_eq!(buffer.range, (12, info[1] * 12));
                assert_eq!((buffer.locks, buffer.unlocks), (1, 1));
                for r in 0..=3 {
                    for c in 0..=r {
                        let i = point(r, c) as u32;
                        let (u, v) = ((r - c) as f64 / 3., c as f64 / 3.);
                        let m = if degree == 1 { 0. } else { 1. };
                        components(&g, i, 0, &[u, v, m * u * v]);
                        components(&g, i, 1, &[1., 0., m * v]);
                        components(&g, i, 2, &[0., 1., m * u]);
                        components(&g, i, 3, &[-m * v, -m * u, 1.]);
                        components(&g, i, 4, &[u, v]);
                    }
                }
            }
            drop(mesh);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn rectangle_spline_basis_preserves_affine_data_and_derivatives_across_spans() {
        unsafe {
            let mut device = TestDevice::new();
            let input = derivatives();
            let mesh = destination(&mut device, input.as_ptr(), 32, 25, 0x110);
            for (basis, d, w) in [
                (0, 3, 4),
                (0, 5, 6),
                (1, 1, 3),
                (1, 3, 5),
                (1, 5, 7),
                (2, 3, 5),
            ] {
                let mut points = Vec::new();
                for y in 0..w {
                    for x in 0..w {
                        points.push([x as f32, y as f32, 1.]);
                    }
                }
                let mut buffer = Buffer::new(&bytes(&points));
                let info = [0, 0, w, w, w, basis, d];
                assert_eq!(
                    D3DXTessellateRectPatch(
                        buffer.ptr(),
                        [4.; 4].as_ptr(),
                        input.as_ptr(),
                        info.as_ptr(),
                        mesh.ptr()
                    ),
                    S_OK
                );
                let g = Geometry::read(Mesh(mesh.ptr())).unwrap();
                let first = if basis == 0 { 0. } else { (d - 1) as f64 * 0.5 };
                let span = if basis == 0 { d as f64 } else { (w - d) as f64 };
                for y in 0..=4 {
                    for x in 0..=4 {
                        let i = 5 * y + x;
                        components(
                            &g,
                            i,
                            0,
                            &[
                                first + span * x as f64 / 4.,
                                first + span * y as f64 / 4.,
                                1.,
                            ],
                        );
                        components(&g, i, 1, &[span, 0., 0.]);
                        components(&g, i, 2, &[0., span, 0.]);
                        components(&g, i, 3, &[0., 0., span * span]);
                    }
                }
            }
            // The two cubic bases have distinct interior interpolation.
            let (_, spline) = axis(1, 3, 4, 0.);
            let (_, catmull) = axis(2, 3, 4, 0.);
            close(spline[1].0, 2. / 3.);
            close(catmull[1].0, 1.);
            close(catmull[0].1, -0.5);
            drop(mesh);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn rt_failures_reject_short_inputs_and_preserve_destination() {
        unsafe {
            let mut device = TestDevice::new();
            let input = derivatives();
            let mut buffer = Buffer::new(&[0; 12 * 4]);
            let mesh = destination(&mut device, input.as_ptr(), 2, 4, 0x110);
            let segments = [1.; 4];
            let info = [0, 0, 2, 2, 2, 0, 1];
            let rect = |b: &mut Buffer, edges: &[f32; 4], data: &[u32; 7]| {
                D3DXTessellateRectPatch(
                    b.ptr(),
                    edges.as_ptr(),
                    input.as_ptr(),
                    data.as_ptr(),
                    mesh.ptr(),
                )
            };
            for bad in [
                [0, 0, 2, 2, 2, 0, 2], // quadratic RT patch
                [0, 0, 2, 2, 2, 2, 1], // Catmull-Rom requires cubic
                [1, 0, 2, 2, 2, 0, 1], // row overflow
                [0, 1, 2, 2, 2, 0, 1], // too few control points
                [0, u32::MAX, u32::MAX, u32::MAX, u32::MAX, 1, 3],
            ] {
                assert_eq!(rect(&mut buffer, &segments, &bad), D3DERR_INVALIDCALL);
            }
            assert_eq!(
                rect(&mut buffer, &[1., 2., 1., 1.], &info),
                D3DERR_INVALIDCALL
            );
            assert_eq!(rect(&mut buffer, &[2.; 4], &info), D3DERR_INVALIDCALL);
            let mut lookup = input;
            lookup[0].method = 5;
            assert_eq!(
                D3DXTessellateRectPatch(
                    buffer.ptr(),
                    segments.as_ptr(),
                    lookup.as_ptr(),
                    info.as_ptr(),
                    mesh.ptr()
                ),
                D3DERR_INVALIDCALL
            );
            for tri in [
                [0, 4, 0, 1],
                [0, 3, 1, 1],
                [0, 6, 0, 2],
                [0, 3, 0, u32::MAX],
            ] {
                assert_eq!(
                    D3DXTessellateTriPatch(
                        buffer.ptr(),
                        segments.as_ptr(),
                        input.as_ptr(),
                        tri.as_ptr(),
                        mesh.ptr()
                    ),
                    D3DERR_INVALIDCALL
                );
            }
            assert_eq!((buffer.locks, buffer.unlocks), (0, 0));
            for slot in [13, 11, 12] {
                buffer.fail = slot;
                assert_eq!(rect(&mut buffer, &segments, &info), E_FAIL);
            }
            assert_eq!((buffer.locks, buffer.unlocks), (1, 1));
            buffer.fail = 0;
            buffer.bad_data = true;
            assert_eq!(rect(&mut buffer, &segments, &info), D3DERR_INVALIDCALL);
            buffer.bad_data = false;
            buffer.data[1..5].copy_from_slice(&f32::NAN.to_le_bytes());
            assert_eq!(rect(&mut buffer, &segments, &info), D3DERR_INVALIDCALL);
            assert_eq!((buffer.locks, buffer.unlocks), (3, 3));
            let g = Geometry::read(Mesh(mesh.ptr())).unwrap();
            assert_eq!(g.vertices, vec![0x55; 4 * 56]);
            assert_eq!(g.faces, [[0, 1, 2]; 2]);
            drop(mesh);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }
}
