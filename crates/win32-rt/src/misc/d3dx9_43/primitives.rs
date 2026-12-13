// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{mesh.c,tests/mesh.c} and
// include/d3dx9shape.h. Copyright (C) 2005 Henri Verbeet, 2006 Ivan Gyurdiev,
// 2008-2009 David Adam, 2008 Luis Busquets, 2009 Henri Verbeet for CodeWeavers,
// 2010 Tony Wasserka, 2011 Dylan Smith, 2011 Michael Mc Donnell,
// 2013 Christian Costa. See LICENSE-LGPL-2.1.
//! Managed D3DX9 primitive meshes with XYZ and normal data. The input
//! dimensions control vertex positions only. Duplicate cap and side vertices
//! keep hard normal seams while adjacency follows the shared positions.

mod teapot;
mod text;
pub(super) use text::create_text;

use super::adjacency;
use super::math::vec3_normalize_val;
use super::mesh_cpu::{reserve, Mesh, BASE_LOCK_INDEX, BASE_LOCK_VERTEX};
use super::{checked_range, D3DERR_INVALIDCALL, D3DXVECTOR3, HRESULT, S_OK};
use std::f32::consts::PI;
use std::ffi::c_void;
use std::mem::{size_of, size_of_val};
use std::ptr::null_mut;

type Hr<T> = Result<T, HRESULT>;
type Out = *mut *mut c_void;
const MANAGED: u32 = 0x220; // D3DXMESH_VB_MANAGED | D3DXMESH_IB_MANAGED
const FVF: u32 = 0x12; // D3DFVF_XYZ | D3DFVF_NORMAL

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Vertex {
    position: D3DXVECTOR3,
    normal: D3DXVECTOR3,
}
const _: () = assert!(size_of::<Vertex>() == 24);

const fn v(x: f32, y: f32, z: f32) -> D3DXVECTOR3 {
    D3DXVECTOR3 { x, y, z }
}
const UP: D3DXVECTOR3 = v(0., 0., 1.);
const DOWN: D3DXVECTOR3 = v(0., 0., -1.);

// Positive X, Y and Z correspond to bits 0, 1 and 2. These identifiers
// keep all six quads connected even when a box dimension is zero.
const BOX_CORNERS: [u32; 24] = [
    0, 4, 6, 2, 2, 6, 7, 3, 3, 7, 5, 1, 4, 0, 1, 5, 4, 5, 7, 6, 0, 2, 3, 1,
];

enum Weld {
    Box,
    Polygon,
    Position,
}

struct Geometry {
    vertices: Vec<Vertex>,
    faces: Vec<[u32; 3]>,
    weld: Weld,
}

fn dimensions(dims: &[f32]) -> Hr<()> {
    if dims.iter().any(|&dim| dim < 0.0 || !dim.is_finite()) {
        Err(D3DERR_INVALIDCALL)
    } else {
        Ok(())
    }
}

// These shapes request a managed, 16-bit index buffer. The all-ones
// index is reserved. Bound products before any iteration or allocation.
fn vertex_count(sides: u32, rows: u32, centers: u32) -> Hr<u32> {
    sides
        .checked_mul(rows)
        .and_then(|n| n.checked_add(centers))
        .filter(|&n| n <= u16::MAX as u32)
        .ok_or(D3DERR_INVALIDCALL)
}

fn rim(n: u32) -> impl Iterator<Item = (u32, u32)> {
    (0..n).map(move |i| (i, (i + 1) % n))
}

// Preserve the separate single-precision sine and cosine calls from
// the D3DX9 primitive formulas. On ARM64, LLVM otherwise merges them
// into __sincosf_stret, which rounds some vertex coordinates differently.
#[inline(never)]
fn sine(angle: f32) -> f32 {
    angle.sin()
}

fn sin_cos(angle: f32) -> (f32, f32) {
    (sine(angle), angle.cos())
}

fn circle(start: f32, step: f32, count: u32) -> Hr<Vec<(f32, f32)>> {
    let mut points = reserve(count as usize)?;
    let mut angle = start;
    for _ in 0..count {
        let (sin, cos) = sin_cos(angle);
        points.push((cos, sin));
        angle += step;
    }
    Ok(points)
}

impl Geometry {
    fn new(vertices: u32, faces: u32, weld: Weld) -> Hr<Self> {
        Ok(Self {
            vertices: reserve(vertices as usize)?,
            faces: reserve(faces as usize)?,
            weld,
        })
    }

    fn vertex(&mut self, position: D3DXVECTOR3, normal: D3DXVECTOR3) {
        self.vertices.push(Vertex { position, normal });
    }

    fn cuboid(width: f32, height: f32, depth: f32) -> Hr<Self> {
        dimensions(&[width, height, depth])?;
        let mut mesh = Self::new(24, 12, Weld::Box)?;
        let normals = [
            v(-1., 0., 0.),
            v(0., 1., 0.),
            v(1., 0., 0.),
            v(0., -1., 0.),
            UP,
            DOWN,
        ];
        for (i, &corner) in BOX_CORNERS.iter().enumerate() {
            let axis = |bit, extent| {
                if corner & bit == 0 {
                    -0.5f32 * extent
                } else {
                    0.5f32 * extent
                }
            };
            mesh.vertex(
                v(axis(1, width), axis(2, height), axis(4, depth)),
                normals[i / 4],
            );
        }
        for start in (0..24).step_by(4) {
            mesh.faces.push([start, start + 1, start + 2]);
            mesh.faces.push([start + 2, start + 3, start]);
        }
        Ok(mesh)
    }

    fn polygon(length: f32, sides: u32) -> Hr<Self> {
        dimensions(&[length])?;
        if sides < 3 {
            return Err(D3DERR_INVALIDCALL);
        }
        let n = vertex_count(sides, 1, 1)?;
        let mut mesh = Self::new(n, sides, Weld::Polygon)?;
        let half = PI / sides as f32;
        let radius = 0.5 * length / half.sin();
        dimensions(&[radius])?;
        mesh.vertex(v(0., 0., 0.), UP);
        for (i, next) in rim(sides) {
            let (sin, cos) = sin_cos(2.0 * half * i as f32);
            mesh.vertex(v(radius * cos, radius * sin, 0.), UP);
            mesh.faces.push([0, i + 1, next + 1]);
        }
        Ok(mesh)
    }

    fn sphere(radius: f32, slices: u32, stacks: u32) -> Hr<Self> {
        dimensions(&[radius])?;
        if slices < 2 || stacks < 2 {
            return Err(D3DERR_INVALIDCALL);
        }
        let n = vertex_count(slices, stacks - 1, 2)?;
        let mut mesh = Self::new(n, 2 * (n - 2), Weld::Position)?;
        // Start each ring at +Y, sweeping toward +X.
        let ring = circle(PI * 0.5, -2.0 * PI / slices as f32, slices)?;
        let step = PI / stacks as f32;
        let mut theta = step;
        mesh.vertex(v(0., 0., radius), UP);
        for _ in 0..stacks - 1 {
            let (sin, cos) = sin_cos(theta);
            for &(x, y) in &ring {
                mesh.vertex(
                    v(radius * sin * x, radius * sin * y, radius * cos),
                    v(sin * x, sin * y, cos),
                );
            }
            theta += step;
        }
        mesh.vertex(v(0., 0., -radius), DOWN);
        for (i, j) in rim(slices) {
            mesh.faces.push([0, j + 1, i + 1]);
        }
        for row in 0..stacks - 2 {
            let a = 1 + row * slices;
            let b = a + slices;
            for (i, j) in rim(slices) {
                mesh.faces.push([a + i, a + j, b + i]);
                mesh.faces.push([a + j, b + j, b + i]);
            }
        }
        let last = n - 1 - slices;
        for (i, j) in rim(slices) {
            mesh.faces.push([last + i, last + j, n - 1]);
        }
        Ok(mesh)
    }

    fn cylinder(radius1: f32, radius2: f32, length: f32, slices: u32, stacks: u32) -> Hr<Self> {
        dimensions(&[radius1, radius2, length])?;
        if slices < 2 || stacks < 1 {
            return Err(D3DERR_INVALIDCALL);
        }
        let n = vertex_count(slices, stacks.checked_add(3).ok_or(D3DERR_INVALIDCALL)?, 2)?;
        let mut mesh = Self::new(n, 2 * slices * (stacks + 1), Weld::Position)?;
        let ring = circle(PI * 0.5, -2.0 * PI / slices as f32, slices)?;
        let mut radius = radius1;
        let delta = radius1 - radius2;
        let dr = delta / stacks as f32;
        let mut z = -length * 0.5;
        let dz = length / stacks as f32;
        let slope = if delta == 0.0 { 0.0 } else { delta / length };
        mesh.vertex(v(0., 0., z), DOWN);
        for &(x, y) in &ring {
            mesh.vertex(v(radius * x, radius * y, z), DOWN);
        }
        for (i, j) in rim(slices) {
            mesh.faces.push([0, i + 1, j + 1]);
        }
        for row in 0..=stacks {
            for &(x, y) in &ring {
                // For zero length and unequal radii the side lies in the
                // XY plane. Its unit normal is the axial limit of the slope.
                let normal = if (slope * slope).is_finite() {
                    vec3_normalize_val(v(x, y, slope))
                } else {
                    v(0., 0., delta.signum())
                };
                mesh.vertex(v(radius * x, radius * y, z), normal);
            }
            if row < stacks {
                let a = 1 + (row + 1) * slices;
                let b = a + slices;
                for (i, j) in rim(slices) {
                    mesh.faces.push([a + i, b + i, a + j]);
                    mesh.faces.push([a + j, b + i, b + j]);
                }
                radius -= dr;
                z += dz;
            }
        }
        let last = n - 1 - slices;
        for &(x, y) in &ring {
            mesh.vertex(v(radius * x, radius * y, z), UP);
        }
        mesh.vertex(v(0., 0., z), UP);
        for (i, j) in rim(slices) {
            mesh.faces.push([last + i, n - 1, last + j]);
        }
        Ok(mesh)
    }

    fn torus(inner: f32, outer: f32, sides: u32, rings: u32) -> Hr<Self> {
        dimensions(&[inner, outer, inner + outer])?;
        if sides < 3 || rings < 3 {
            return Err(D3DERR_INVALIDCALL);
        }
        let n = vertex_count(sides, rings, 0)?;
        let mut mesh = Self::new(n, 2 * n, Weld::Position)?;
        let tube = circle(0., PI / sides as f32 * 2., sides)?;
        let step = PI / rings as f32 * -2.;
        let mut theta = 0.0f32;
        for (ring, next) in rim(rings) {
            let (sin, cos) = sin_cos(theta);
            for &(x, z) in &tube {
                let radial = inner * x + outer;
                mesh.vertex(
                    v(radial * cos, radial * sin, inner * z),
                    v(x * cos, x * sin, z),
                );
            }
            let a = ring * sides;
            let b = next * sides;
            for (i, j) in rim(sides) {
                mesh.faces.push([a + i, a + j, b + i]);
                mesh.faces.push([b + i, a + j, b + j]);
            }
            theta += step;
        }
        Ok(mesh)
    }

    fn neighbors(&self) -> Hr<Vec<u32>> {
        match self.weld {
            Weld::Box => adjacency::from_representatives(&BOX_CORNERS, &self.faces),
            Weld::Polygon => {
                let mut result = reserve(3 * self.faces.len())?;
                let n = self.faces.len() as u32;
                for (i, next) in rim(n) {
                    result.extend_from_slice(&[(i + n - 1) % n, u32::MAX, next]);
                }
                Ok(result)
            }
            Weld::Position => {
                let mut points = reserve(self.vertices.len())?;
                points.extend(self.vertices.iter().map(|v| v.position));
                adjacency::adjacency(&points, &self.faces, 0.)
            }
        }
    }

    fn adjacency_buffer(&self) -> Hr<Vec<u8>> {
        let neighbors = self.neighbors()?;
        let mut bytes = reserve(size_of_val(neighbors.as_slice()))?;
        for n in neighbors {
            bytes.extend_from_slice(&n.to_le_bytes());
        }
        Ok(bytes)
    }

    unsafe fn upload(&self, mesh: Mesh) -> Hr<()> {
        if mesh.get(4)? as usize != self.faces.len()
            || mesh.get(5)? as usize != self.vertices.len()
            || mesh.get(6)? != FVF
            || mesh.get(8)? as usize != size_of::<Vertex>()
            || mesh.get(9)? & 1 != 0
        {
            return Err(D3DERR_INVALIDCALL);
        }
        mesh.with_buffer(BASE_LOCK_VERTEX, 0, |vb| {
            mesh.with_buffer(BASE_LOCK_INDEX, 0, |ib| {
                let vertex_bytes = size_of_val(self.vertices.as_slice());
                let index_bytes = self.faces.len() * size_of::<[u16; 3]>();
                checked_range(vb, vertex_bytes, true)?;
                checked_range(ib, index_bytes, true)?;
                let vb_end = (vb as usize)
                    .checked_add(vertex_bytes)
                    .ok_or(D3DERR_INVALIDCALL)?;
                let ib_end = (ib as usize)
                    .checked_add(index_bytes)
                    .ok_or(D3DERR_INVALIDCALL)?;
                if (vb as usize) < ib_end && (ib as usize) < vb_end {
                    return Err(D3DERR_INVALIDCALL);
                }
                // The caller's lock addresses need not have natural alignment.
                std::ptr::copy_nonoverlapping(
                    self.vertices.as_ptr().cast::<u8>(),
                    vb,
                    vertex_bytes,
                );
                for (i, face) in self.faces.iter().enumerate() {
                    ib.cast::<[u16; 3]>()
                        .add(i)
                        .write_unaligned(face.map(|v| v as u16));
                }
                Ok(())
            })
        })
    }
}

fn outputs(mesh: Out, adjacency: Out) -> Hr<()> {
    checked_range(mesh, 1, true)?;
    if !adjacency.is_null() {
        checked_range(adjacency, 1, true)?;
        if (mesh as usize).abs_diff(adjacency as usize) < size_of::<*mut c_void>() {
            return Err(D3DERR_INVALIDCALL);
        }
    }
    Ok(())
}

unsafe fn create(
    device: *mut c_void,
    out: Out,
    adjacency: Out,
    build: impl FnOnce() -> Hr<Geometry>,
) -> Hr<()> {
    if device.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    outputs(out, adjacency)?;
    let geometry = build()?;
    let neighbors = if adjacency.is_null() {
        None
    } else {
        Some(geometry.adjacency_buffer()?)
    };
    let mut object = null_mut::<c_void>();
    let hr = super::D3DXCreateMeshFVF(
        geometry.faces.len() as u32,
        geometry.vertices.len() as u32,
        MANAGED,
        FVF,
        device,
        &mut object,
    );
    if hr < 0 {
        return Err(hr);
    }
    // Device allocation and buffer locks may run arbitrary guest callbacks.
    // Publish neither output until all of them, including unlock, succeed.
    let result = geometry
        .upload(Mesh(object))
        .and_then(|_| outputs(out, adjacency));
    if let Err(hr) = result {
        crate::com::com_call_release(object);
        return Err(hr);
    }
    if let Some(bytes) = neighbors {
        adjacency.write_unaligned(super::blob::new(bytes));
    }
    out.write_unaligned(object);
    Ok(())
}

pub unsafe extern "win64" fn D3DXCreateTeapot(
    device: *mut c_void,
    out: Out,
    adjacency: Out,
) -> HRESULT {
    create(device, out, adjacency, teapot::build).map_or_else(|e| e, |()| S_OK)
}

pub(super) unsafe fn create_box(
    device: *mut c_void,
    width: f32,
    height: f32,
    depth: f32,
    out: Out,
    adjacency: Out,
) -> HRESULT {
    create(device, out, adjacency, || {
        Geometry::cuboid(width, height, depth)
    })
    .err()
    .unwrap_or(S_OK)
}

pub(super) unsafe fn create_polygon(
    device: *mut c_void,
    length: f32,
    sides: u32,
    out: Out,
    adjacency: Out,
) -> HRESULT {
    create(device, out, adjacency, || Geometry::polygon(length, sides))
        .err()
        .unwrap_or(S_OK)
}

pub(super) unsafe fn create_sphere(
    device: *mut c_void,
    radius: f32,
    slices: u32,
    stacks: u32,
    out: Out,
    adjacency: Out,
) -> HRESULT {
    create(device, out, adjacency, || {
        Geometry::sphere(radius, slices, stacks)
    })
    .err()
    .unwrap_or(S_OK)
}

pub(super) unsafe fn create_cylinder(
    device: *mut c_void,
    radius1: f32,
    radius2: f32,
    length: f32,
    slices: u32,
    stacks: u32,
    out: Out,
    adjacency: Out,
) -> HRESULT {
    create(device, out, adjacency, || {
        Geometry::cylinder(radius1, radius2, length, slices, stacks)
    })
    .err()
    .unwrap_or(S_OK)
}

pub(super) unsafe fn create_torus(
    device: *mut c_void,
    inner: f32,
    outer: f32,
    sides: u32,
    rings: u32,
    out: Out,
    adjacency: Out,
) -> HRESULT {
    create(device, out, adjacency, || {
        Geometry::torus(inner, outer, sides, rings)
    })
    .err()
    .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::math::{vec3_cross, vec3_dot, vec3_len, vec3_sub};
    use super::*;

    fn close(a: D3DXVECTOR3, b: D3DXVECTOR3) {
        assert!(vec3_len(vec3_sub(a, b)) < 0.00001, "{a:?} vs {b:?}");
    }

    fn check_mesh(g: &Geometry, vertices: usize, faces: usize, boundary: usize) {
        assert_eq!((g.vertices.len(), g.faces.len()), (vertices, faces));
        for vertex in &g.vertices {
            assert!((vec3_len(vertex.normal) - 1.0).abs() < 0.00001);
        }
        for face in &g.faces {
            let [a, b, c] = face.map(|i| g.vertices[i as usize]);
            let cross = vec3_cross(
                vec3_sub(b.position, a.position),
                vec3_sub(c.position, a.position),
            );
            let projection =
                vec3_dot(cross, a.normal) + vec3_dot(cross, b.normal) + vec3_dot(cross, c.normal);
            assert!(
                projection > 0.,
                "non-outward triangle {face:?}: {projection}"
            );
        }
        let links = g.neighbors().unwrap();
        assert_eq!(links.len(), faces * 3);
        assert_eq!(links.iter().filter(|&&i| i == u32::MAX).count(), boundary);
        for (slot, &adjacent) in links.iter().enumerate() {
            if adjacent == u32::MAX {
                continue;
            }
            let face = slot / 3;
            let other = adjacent as usize;
            assert_ne!(face, other);
            let back = links[other * 3..other * 3 + 3]
                .iter()
                .position(|&i| i == face as u32)
                .unwrap();
            let position = |face: usize, corner: usize| {
                g.vertices[g.faces[face][corner % 3] as usize].position
            };
            assert_eq!(position(face, slot), position(other, back + 1));
            assert_eq!(position(face, slot + 1), position(other, back));
        }
    }

    #[test]
    fn teapot_welds_patch_seams_and_retains_open_rims() {
        let g = teapot::build().unwrap();
        // Body and lid each have a 24-edge rim. The handle and spout
        // each have two 12-edge openings.
        check_mesh(&g, 1178, 2256, 96);
        assert!(g.vertices.iter().any(|v| v.position.x < -0.7));
        assert!(g.vertices.iter().any(|v| v.position.x > 0.8));
        assert_eq!(g.adjacency_buffer().unwrap().len(), 2256 * 12);
    }

    #[test]
    fn box_corner_order_and_adjacency_match_the_wine_readback() {
        let g = Geometry::cuboid(2., 4., 6.).unwrap();
        check_mesh(&g, 24, 12, 0);
        assert_eq!(
            g.vertices[0],
            Vertex {
                position: v(-1., -2., -3.),
                normal: v(-1., 0., 0.)
            }
        );
        assert_eq!(
            g.vertices[18],
            Vertex {
                position: v(1., 2., 3.),
                normal: UP
            }
        );
        assert_eq!(&g.faces[..2], &[[0, 1, 2], [2, 3, 0]]);
        assert_eq!(&g.faces[10..], &[[20, 21, 22], [22, 23, 20]]);
        let expected = [
            6, 9, 1, 2, 10, 0, 1, 9, 3, 4, 10, 2, 3, 8, 5, 7, 11, 4, 0, 11, 7, 5, 8, 6, 7, 4, 9, 2,
            0, 8, 1, 3, 11, 5, 6, 10,
        ];
        assert_eq!(g.neighbors().unwrap(), expected);
        assert_eq!(
            Geometry::cuboid(0., 0., 0.).unwrap().neighbors().unwrap(),
            expected
        );
    }

    #[test]
    fn polygon_length_is_the_edge_length_and_boundary_faces_wrap() {
        let g = Geometry::polygon(3., 11).unwrap();
        check_mesh(&g, 12, 11, 11);
        let neighbors = g.neighbors().unwrap();
        for i in 0..11 {
            let [center, a, b] = g.faces[i];
            assert_eq!(center, 0);
            let edge = vec3_sub(
                g.vertices[b as usize].position,
                g.vertices[a as usize].position,
            );
            assert!((vec3_len(edge) - 3.).abs() < 0.00001);
            assert_eq!(
                &neighbors[i * 3..i * 3 + 3],
                &[(i as u32 + 10) % 11, u32::MAX, (i as u32 + 1) % 11]
            );
        }
        assert_eq!(g.faces[10], [0, 11, 1]);
    }

    #[test]
    fn large_polygon_matches_scalar_single_precision_vertex_positions() {
        // The 32,000-sided polygon in the Wine tests magnifies a different
        // rounding of sinf or cosf beyond its coordinate tolerance.
        // Evaluate one axis per pass to keep these reference calls separate.
        let sides = 32_000u32;
        let g = Geometry::polygon(20., sides).unwrap();
        let radius = g.vertices[1].position.x;
        let step = 2. * (PI / sides as f32);
        for i in 0..sides {
            let angle = step * i as f32;
            let p = g.vertices[i as usize + 1].position;
            assert_eq!(p.x, radius * angle.cos(), "x at {i}");
        }
        for i in 0..sides {
            let angle = step * i as f32;
            let p = g.vertices[i as usize + 1].position;
            assert_eq!(p.y, radius * angle.sin(), "y at {i}");
        }
    }

    #[test]
    fn sphere_poles_rings_and_last_strip_share_their_edges() {
        let g = Geometry::sphere(2., 4, 3).unwrap();
        check_mesh(&g, 10, 16, 0);
        assert_eq!(
            g.vertices[0],
            Vertex {
                position: v(0., 0., 2.),
                normal: UP
            }
        );
        close(g.vertices[1].position, v(0., 3f32.sqrt(), 1.));
        close(g.vertices[2].position, v(3f32.sqrt(), 0., 1.));
        assert_eq!(
            g.vertices[9],
            Vertex {
                position: v(0., 0., -2.),
                normal: DOWN
            }
        );
        assert_eq!(g.faces[0], [0, 2, 1]);
        assert_eq!(g.faces[3], [0, 1, 4]);
        assert_eq!(&g.faces[4..6], &[[1, 2, 5], [2, 6, 5]]);
        assert_eq!(&g.faces[10..12], &[[4, 1, 8], [1, 5, 8]]);
        assert_eq!(g.faces[15], [8, 5, 9]);
        let tiny = Geometry::sphere(0., 2, 2).unwrap();
        assert_eq!((tiny.vertices.len(), tiny.faces.len()), (4, 4));
    }

    #[test]
    fn tapered_cylinder_has_distinct_cap_normals_and_connected_rims() {
        let g = Geometry::cylinder(3., 2., 4., 4, 2).unwrap();
        check_mesh(&g, 22, 24, 0);
        assert_eq!(
            g.vertices[0],
            Vertex {
                position: v(0., 0., -2.),
                normal: DOWN
            }
        );
        close(g.vertices[1].position, v(0., 3., -2.));
        assert_eq!(g.vertices[1].position, g.vertices[5].position);
        assert_eq!(g.vertices[1].normal, DOWN);
        close(g.vertices[5].normal, vec3_normalize_val(v(0., 1., 0.25)));
        close(g.vertices[9].position, v(0., 2.5, 0.));
        assert_eq!(g.vertices[13].position, g.vertices[17].position);
        assert_eq!(g.vertices[17].normal, UP);
        assert_eq!(g.vertices[21].position, v(0., 0., 2.));
        assert_eq!(&g.faces[4..6], &[[5, 9, 6], [6, 9, 10]]);
        assert_eq!(g.faces[23], [20, 21, 17]);
        let links = g.neighbors().unwrap();
        assert_eq!((links[1], links[14]), (4, 0));
        let flat = Geometry::cylinder(0., 0., 0., 2, 1).unwrap();
        close(flat.vertices[3].normal, v(0., 1., 0.));
        let flat = Geometry::cylinder(1., 2., 0., 3, 1).unwrap();
        assert_eq!(flat.vertices[4].normal, DOWN);
    }

    #[test]
    fn torus_closes_the_tube_and_the_final_ring_in_index_order() {
        let g = Geometry::torus(1., 3., 4, 3).unwrap();
        check_mesh(&g, 12, 24, 0);
        assert_eq!(
            g.vertices[0],
            Vertex {
                position: v(4., 0., 0.),
                normal: v(1., 0., 0.)
            }
        );
        close(g.vertices[1].position, v(3., 0., 1.));
        close(g.vertices[4].position, v(-2., -2. * 3f32.sqrt(), 0.));
        assert_eq!(&g.faces[..2], &[[0, 1, 4], [4, 1, 5]]);
        assert_eq!(&g.faces[6..8], &[[3, 0, 7], [7, 0, 4]]);
        assert_eq!(&g.faces[22..24], &[[11, 8, 3], [3, 8, 0]]);
    }

    #[test]
    fn invalid_counts_and_dimensions_are_rejected_before_device_allocation() {
        assert!(matches!(
            Geometry::cuboid(-1., 1., 1.),
            Err(D3DERR_INVALIDCALL)
        ));
        assert!(matches!(Geometry::polygon(1., 2), Err(D3DERR_INVALIDCALL)));
        assert!(matches!(
            Geometry::sphere(1., 1, 2),
            Err(D3DERR_INVALIDCALL)
        ));
        assert!(matches!(
            Geometry::sphere(1., 2, 1),
            Err(D3DERR_INVALIDCALL)
        ));
        assert!(matches!(
            Geometry::cylinder(1., 1., 1., 2, 0),
            Err(D3DERR_INVALIDCALL)
        ));
        assert!(matches!(
            Geometry::torus(1., 1., 3, 2),
            Err(D3DERR_INVALIDCALL)
        ));
        assert!(matches!(
            Geometry::torus(1., 1., 256, 256),
            Err(D3DERR_INVALIDCALL)
        ));
        assert!(matches!(
            Geometry::polygon(1., u32::MAX),
            Err(D3DERR_INVALIDCALL)
        ));
        assert!(matches!(
            Geometry::sphere(1., u32::MAX, u32::MAX),
            Err(D3DERR_INVALIDCALL)
        ));
        assert!(matches!(
            Geometry::cylinder(1., 1., 1., 2, u32::MAX),
            Err(D3DERR_INVALIDCALL)
        ));
        assert!(matches!(
            Geometry::torus(f32::INFINITY, 1., 8, 8),
            Err(D3DERR_INVALIDCALL)
        ));
    }

    #[test]
    fn managed_mesh_calls_publish_owned_buffers_with_unaligned_outputs() {
        use super::super::mesh_object::tests::TestDevice;
        unsafe {
            let mut device = TestDevice::new();
            let mut raw = [0xcc; 1 + 2 * size_of::<*mut c_void>()];
            let mesh = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            let adjacency = mesh.add(1);
            assert_eq!(
                create_box(null_mut(), 1., 2., 3., mesh, adjacency),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_torus(device.ptr(), 1., 2., 3, 4, null_mut(), adjacency),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_sphere(device.ptr(), 1., 3, 3, mesh, mesh),
                D3DERR_INVALIDCALL
            );
            assert!(raw.iter().all(|&b| b == 0xcc));
            for i in 0..5 {
                let (hr, expected) = match i {
                    0 => (
                        create_box(device.ptr(), 1., 2., 3., mesh, adjacency),
                        Geometry::cuboid(1., 2., 3.),
                    ),
                    1 => (
                        create_polygon(device.ptr(), 2., 7, mesh, adjacency),
                        Geometry::polygon(2., 7),
                    ),
                    2 => (
                        create_sphere(device.ptr(), 2., 4, 4, mesh, adjacency),
                        Geometry::sphere(2., 4, 4),
                    ),
                    3 => (
                        create_cylinder(device.ptr(), 1., 2., 3., 4, 1, mesh, adjacency),
                        Geometry::cylinder(1., 2., 3., 4, 1),
                    ),
                    _ => (
                        create_torus(device.ptr(), 1., 3., 4, 4, mesh, adjacency),
                        Geometry::torus(1., 3., 4, 4),
                    ),
                };
                assert_eq!(hr, S_OK);
                let expected = expected.unwrap();
                assert_eq!(raw[0], 0xcc);
                let object = Mesh(mesh.read_unaligned());
                let buffer = adjacency.read_unaligned();
                assert!(!object.0.is_null() && !buffer.is_null());
                assert!(device.refs() > 1);
                assert_eq!(object.get(9).unwrap(), MANAGED);
                assert_eq!(object.get(6).unwrap(), FVF);
                object
                    .with_buffer(BASE_LOCK_VERTEX, 0x10, |data| {
                        for (i, &v) in expected.vertices.iter().enumerate() {
                            assert_eq!(data.cast::<Vertex>().add(i).read_unaligned(), v);
                        }
                        Ok(())
                    })
                    .unwrap();
                object
                    .with_buffer(BASE_LOCK_INDEX, 0x10, |data| {
                        for (i, &f) in expected.faces.iter().enumerate() {
                            assert_eq!(
                                data.cast::<[u16; 3]>()
                                    .add(i)
                                    .read_unaligned()
                                    .map(u32::from),
                                f
                            );
                        }
                        Ok(())
                    })
                    .unwrap();
                let bytes = crate::com::com_call_slot_raw(buffer, 3, &[]).unwrap() as *const u8;
                let size = crate::com::com_call_slot_raw(buffer, 4, &[]).unwrap() as usize;
                assert_eq!(size, expected.faces.len() * 12);
                assert_eq!(
                    std::slice::from_raw_parts(bytes, size),
                    expected.adjacency_buffer().unwrap()
                );
                assert_eq!(crate::com::com_call_release(buffer), 0);
                assert_eq!(crate::com::com_call_release(object.0), 0);
                assert_eq!(device.refs(), 1);
            }
            assert_eq!(
                create_sphere(device.ptr(), 1., 2, 2, mesh, null_mut()),
                S_OK
            );
            assert_eq!(crate::com::com_call_release(mesh.read_unaligned()), 0);
            assert_eq!(device.refs(), 1);
        }
    }
}
