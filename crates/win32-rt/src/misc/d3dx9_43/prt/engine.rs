// SPDX-License-Identifier: LGPL-2.1-or-later
// Interface layout, IID and constants from Wine 12.0-rc2 include/d3dx9mesh.h
// (C) 2009 David Adam, 2010 Tony Wasserka. See LICENSE-LGPL-2.1.
//! CPU Precomputed Radiance Transfer (PRT) simulation engine (`ID3DXPRTEngine`)
//! and `D3DXCreatePRTEngine` factory.
//! <https://learn.microsoft.com/windows/win32/direct3d9/id3dxprtengine>
//!
//! Performs deterministic stratified hemisphere/sphere Monte Carlo ray-traced
//! direct SH transfer, single-bounce interreflection, Jensen dipole subsurface
//! scattering, volume/surface sampling, LDPRT zonal fitting, mesh refinement,
//! and ray-mesh intersection queries against `ID3DXMesh` and `ID3DXPRTBuffer`.
//! `ComputeDirectLightingSHGPU` validates device/flags and runs the same CPU
//! ray-traced direct lighting transfer with normal bias.

use super::super::fill::TextureLevel;
use super::super::imt::Callback;
use super::super::math::{
    sh_eval_direction, D3DXCOLOR, D3DXSH_MAXORDER, D3DXSH_MINORDER, D3DXVECTOR2, D3DXVECTOR3,
};
use super::super::mesh::TYPE_SIZE;
use super::super::mesh_cpu::Mesh;
use super::super::mesh_object::{pack, unpack};
use super::super::mesh_parts::Geometry;
use super::super::surface_load::{Pixels, Transfer, NONE};
use super::files::read_samples;
use super::*;
use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
use std::f32::consts::PI;
use std::ptr::addr_of;

const IID_PRT_ENGINE: Guid = guid("683a4278-cd5f-4d24-90ad-c4e1b6855d53");
const DEFAULT_MIN_T: f32 = 1e-5;
const DEFAULT_MAX_T: f32 = 1e30;
const DEFAULT_RAYS: u32 = 1024;
const MAX_RAYS: u32 = 65_536;
const MAX_SUBDIV_VERTS: usize = 262_144;
const D3DFMT_A32B32G32R32F: u32 = 116;

// D3DXSHGPUSIMOPT flags (include/d3dx9mesh.h).
const GPU_SIM_MASK: u32 = 0x7;

/// Win64 `D3DXSHMATERIAL` (60 bytes, include/d3dx9mesh.h).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct ShMaterial {
    diffuse: [f32; 4],
    mirror: BOOL,
    subsurf: BOOL,
    relative_ior: f32,
    absorption: [f32; 4],
    reduced_scattering: [f32; 4],
}
const _: () = assert!(size_of::<ShMaterial>() == 60);

impl Default for ShMaterial {
    fn default() -> Self {
        Self {
            diffuse: [1.0, 1.0, 1.0, 1.0],
            mirror: 0,
            subsurf: 0,
            relative_ior: 1.3,
            absorption: [0.0; 4],
            reduced_scattering: [0.0; 4],
        }
    }
}

#[derive(Clone)]
struct TexelMap {
    width: u32,
    height: u32,
    faces: Vec<u32>,
    bary: Vec<[f32; 2]>,
    gutter: Vec<u8>,
    albedo: Vec<[f32; 4]>,
    normals: Option<Vec<[f32; 3]>>,
}

#[derive(Clone)]
struct MeshData {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    faces: Vec<[u32; 3]>,
}

struct Engine {
    geometry: Geometry,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    blocker: Option<(Vec<[f32; 3]>, Vec<[u32; 3]>)>,
    materials: Vec<ShMaterial>,
    length_scale: f32,
    vertex_albedo: Vec<[f32; 4]>,
    texels: Option<TexelMap>,
    face_remap: Vec<u32>,
    vert_remap: Vec<[u32; 3]>,
    vert_weights: Vec<[f32; 3]>,
    min_t: f32,
    max_t: f32,
    num_rays: u32,
    use_sphere: bool,
    use_cosine: bool,
    adaptive: bool,
    adaptive_thresh: f32,
    callback: Option<(Callback, f32)>,
    bounce_cached: bool,
    ss_cached: bool,
}

type State = Mutex<Engine>;
type EngineObj = *mut ComObj<State>;

#[derive(Clone)]
struct SimSnapshot {
    mesh: MeshData,
    blocker: Option<(Vec<[f32; 3]>, Vec<[u32; 3]>)>,
    albedo: Vec<[f32; 4]>,
    texels: Option<TexelMap>,
    materials: Vec<ShMaterial>,
    length_scale: f32,
    min_t: f32,
    max_t: f32,
    num_rays: u32,
    use_sphere: bool,
    use_cosine: bool,
    callback: Option<(Callback, f32)>,
}

impl Engine {
    fn snapshot(&self) -> SimSnapshot {
        SimSnapshot {
            mesh: MeshData {
                positions: self.positions.clone(),
                normals: self.normals.clone(),
                faces: self.geometry.faces.clone(),
            },
            blocker: self.blocker.clone(),
            albedo: self.vertex_albedo.clone(),
            texels: self.texels.clone(),
            materials: self.materials.clone(),
            length_scale: self.length_scale,
            min_t: self.min_t,
            max_t: self.max_t,
            num_rays: self.num_rays,
            use_sphere: self.use_sphere,
            use_cosine: self.use_cosine,
            callback: self.callback,
        }
    }

    fn refine(&mut self, min_edge_length: f32, max_subdiv: u32) -> PrtResult {
        if !min_edge_length.is_finite() || min_edge_length <= 0.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        if max_subdiv == 0 {
            return Ok(());
        }
        let min_sq = min_edge_length * min_edge_length;
        let stride = self.geometry.layout.stride;
        let pos_elem = self
            .geometry
            .layout
            .attributes()
            .iter()
            .copied()
            .find(|e| e.stream == 0 && e.usage == 0 && e.usage_index == 0 && e.method == 0);
        let norm_elem = self
            .geometry
            .layout
            .attributes()
            .iter()
            .copied()
            .find(|e| e.stream == 0 && e.usage == 3 && e.usage_index == 0 && e.method == 0);

        for _ in 0..max_subdiv.min(8) {
            let mut next_faces = Vec::with_capacity(self.geometry.faces.len());
            let mut next_attrs = Vec::with_capacity(self.geometry.attributes.len());
            let mut next_remap = Vec::with_capacity(self.face_remap.len());
            let mut edge_mid: HashMap<(u32, u32), u32> = HashMap::new();
            let mut split_any = false;

            for fi in 0..self.geometry.faces.len() {
                let [i0, i1, i2] = self.geometry.faces[fi];
                let attr = self.geometry.attributes[fi];
                let orig_face = self.face_remap[fi];
                let p0 = self.positions[i0 as usize];
                let p1 = self.positions[i1 as usize];
                let p2 = self.positions[i2 as usize];
                let d01 = dist_sq(p0, p1);
                let d12 = dist_sq(p1, p2);
                let d20 = dist_sq(p2, p0);
                let max_d = d01.max(d12).max(d20);
                if max_d <= min_sq || self.positions.len() + 3 > MAX_SUBDIV_VERTS {
                    next_faces.push([i0, i1, i2]);
                    next_attrs.push(attr);
                    next_remap.push(orig_face);
                    continue;
                }
                split_any = true;
                let mut midpoint = |a: u32, b: u32| -> PrtResult<u32> {
                    let key = if a < b { (a, b) } else { (b, a) };
                    if let Some(&idx) = edge_mid.get(&key) {
                        return Ok(idx);
                    }
                    let idx = self.positions.len() as u32;
                    let pa = self.positions[a as usize];
                    let pb = self.positions[b as usize];
                    let pm = [
                        0.5 * (pa[0] + pb[0]),
                        0.5 * (pa[1] + pb[1]),
                        0.5 * (pa[2] + pb[2]),
                    ];
                    let na = self.normals[a as usize];
                    let nb = self.normals[b as usize];
                    let nm = normalize_or(
                        [na[0] + nb[0], na[1] + nb[1], na[2] + nb[2]],
                        na,
                    );
                    let aa = self.vertex_albedo[a as usize];
                    let ab = self.vertex_albedo[b as usize];
                    let am = [
                        0.5 * (aa[0] + ab[0]),
                        0.5 * (aa[1] + ab[1]),
                        0.5 * (aa[2] + ab[2]),
                        0.5 * (aa[3] + ab[3]),
                    ];
                    let mut vbytes = self.geometry.vertices
                        [a as usize * stride..(a as usize + 1) * stride]
                        .to_vec();
                    if let Some(pe) = pos_elem {
                        let off = usize::from(pe.offset);
                        let end = off + usize::from(TYPE_SIZE[pe.elem_type as usize]);
                        let _ = pack(pe.elem_type, [pm[0], pm[1], pm[2], 1.0], &mut vbytes[off..end]);
                    }
                    if let Some(ne) = norm_elem {
                        let off = usize::from(ne.offset);
                        let end = off + usize::from(TYPE_SIZE[ne.elem_type as usize]);
                        let _ = pack(ne.elem_type, [nm[0], nm[1], nm[2], 0.0], &mut vbytes[off..end]);
                    }
                    self.geometry.vertices.extend_from_slice(&vbytes);
                    self.positions.push(pm);
                    self.normals.push(nm);
                    self.vertex_albedo.push(am);
                    // Record midpoint as 50/50 blend of parent vertices' primary origins.
                    let ra = self.vert_remap[a as usize][0];
                    let rb = self.vert_remap[b as usize][0];
                    self.vert_remap.push([ra, rb, 0]);
                    self.vert_weights.push([0.5, 0.5, 0.0]);
                    edge_mid.insert(key, idx);
                    Ok(idx)
                };
                // Longest-edge bisection keeps triangles well-conditioned without T-junctions
                // inside the same refinement pass when shared edges split together.
                let (m, f_a, f_b) = if d01 >= d12 && d01 >= d20 {
                    let m = midpoint(i0, i1)?;
                    (m, [i0, m, i2], [m, i1, i2])
                } else if d12 >= d20 {
                    let m = midpoint(i1, i2)?;
                    (m, [i0, i1, m], [i0, m, i2])
                } else {
                    let m = midpoint(i2, i0)?;
                    (m, [i0, i1, m], [m, i1, i2])
                };
                let _ = m;
                next_faces.push(f_a);
                next_attrs.push(attr);
                next_remap.push(orig_face);
                next_faces.push(f_b);
                next_attrs.push(attr);
                next_remap.push(orig_face);
            }
            self.geometry.faces = next_faces;
            self.geometry.attributes = next_attrs;
            self.face_remap = next_remap;
            if !split_any {
                break;
            }
        }
        Ok(())
    }
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale3(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = sub3(a, b);
    dot3(d, d)
}
fn len3(v: [f32; 3]) -> f32 {
    dot3(v, v).sqrt()
}
fn normalize_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let l = len3(v);
    if l > 1e-12 && l.is_finite() {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        fallback
    }
}
fn finite3(v: [f32; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}
fn finite4(v: [f32; 4]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite() && v[3].is_finite()
}

/// Möller–Trumbore ray-triangle intersection returning `(t, u, v)`.
fn ray_tri(
    orig: [f32; 3],
    dir: [f32; 3],
    v0: [f32; 3],
    v1: [f32; 3],
    v2: [f32; 3],
    min_t: f32,
    max_t: f32,
) -> Option<(f32, f32, f32)> {
    let e1 = sub3(v1, v0);
    let e2 = sub3(v2, v0);
    let h = cross3(dir, e2);
    let det = dot3(e1, h);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = sub3(orig, v0);
    let u = inv * dot3(s, h);
    if !(-1e-6..=1.0 + 1e-6).contains(&u) {
        return None;
    }
    let q = cross3(s, e1);
    let v = inv * dot3(dir, q);
    if v < -1e-6 || u + v > 1.0 + 1e-6 {
        return None;
    }
    let t = inv * dot3(e2, q);
    if t >= min_t && t <= max_t {
        Some((t, u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)))
    } else {
        None
    }
}

fn any_hit_triangles(
    positions: &[[f32; 3]],
    faces: &[[u32; 3]],
    orig: [f32; 3],
    dir: [f32; 3],
    min_t: f32,
    max_t: f32,
) -> bool {
    for &[i0, i1, i2] in faces {
        if ray_tri(
            orig,
            dir,
            positions[i0 as usize],
            positions[i1 as usize],
            positions[i2 as usize],
            min_t,
            max_t,
        )
        .is_some()
        {
            return true;
        }
    }
    false
}

fn closest_hit_triangles(
    positions: &[[f32; 3]],
    faces: &[[u32; 3]],
    orig: [f32; 3],
    dir: [f32; 3],
    min_t: f32,
    max_t: f32,
) -> Option<(u32, f32, f32, f32)> {
    let mut best_t = max_t;
    let mut best: Option<(u32, f32, f32, f32)> = None;
    for (fi, &[i0, i1, i2]) in faces.iter().enumerate() {
        if let Some((t, u, v)) = ray_tri(
            orig,
            dir,
            positions[i0 as usize],
            positions[i1 as usize],
            positions[i2 as usize],
            min_t,
            best_t,
        ) {
            best_t = t;
            best = Some((fi as u32, u, v, t));
        }
    }
    best
}

fn shadow_hit(
    mesh: &MeshData,
    blocker: Option<&(Vec<[f32; 3]>, Vec<[u32; 3]>)>,
    orig: [f32; 3],
    dir: [f32; 3],
    min_t: f32,
    max_t: f32,
) -> bool {
    if any_hit_triangles(&mesh.positions, &mesh.faces, orig, dir, min_t, max_t) {
        return true;
    }
    if let Some((bp, bf)) = blocker {
        return any_hit_triangles(bp, bf, orig, dir, min_t, max_t);
    }
    false
}

/// Deterministic Fibonacci-lattice directions over the unit sphere or +Z hemisphere.
fn sample_directions(n: u32, sphere: bool) -> Vec<[f32; 3]> {
    let n = n.clamp(1, MAX_RAYS) as usize;
    let golden = PI * (3.0 - 5.0f32.sqrt());
    let mut dirs = Vec::with_capacity(n);
    for i in 0..n {
        let u = (i as f32 + 0.5) / n as f32;
        let z = if sphere { 1.0 - 2.0 * u } else { 1.0 - u };
        let r = (1.0 - z * z).max(0.0).sqrt();
        let phi = golden * i as f32;
        dirs.push([r * phi.cos(), r * phi.sin(), z]);
    }
    dirs
}

fn basis_from_normal(n: [f32; 3]) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let n = normalize_or(n, [0.0, 0.0, 1.0]);
    let up = if n[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let t = normalize_or(cross3(up, n), [1.0, 0.0, 0.0]);
    let b = cross3(n, t);
    (t, b, n)
}

fn eval_sh(order: u32, dir: [f32; 3]) -> [f32; 36] {
    let mut out = [0.0f32; 36];
    let v = D3DXVECTOR3 {
        x: dir[0],
        y: dir[1],
        z: dir[2],
    };
    unsafe {
        sh_eval_direction(out.as_mut_ptr(), order, addr_of!(v));
    }
    out
}

fn extract_mesh_arrays(
    geometry: &Geometry,
    extract_uv: bool,
) -> PrtResult<(Vec<[f32; 3]>, Vec<[f32; 3]>)> {
    let stride = geometry.layout.stride;
    if stride == 0 || geometry.vertices.len() % stride != 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    let nv = geometry.vertices.len() / stride;
    if nv == 0 || geometry.faces.is_empty() {
        return Err(D3DERR_INVALIDCALL);
    }
    let find_attr = |usage: u8| {
        geometry
            .layout
            .attributes()
            .iter()
            .copied()
            .find(|e| e.stream == 0 && e.usage == usage && e.usage_index == 0 && e.method == 0)
    };
    let pos_elem = find_attr(0).ok_or(D3DERR_INVALIDCALL)?;
    let norm_elem = find_attr(3);
    let uv_elem = if extract_uv {
        Some(find_attr(5).ok_or(D3DERR_INVALIDCALL)?)
    } else {
        None
    };

    let mut positions = Vec::new();
    positions.try_reserve_exact(nv).map_err(|_| E_OUTOFMEMORY)?;
    let pos_off = usize::from(pos_elem.offset);
    let pos_end = pos_off + usize::from(TYPE_SIZE[pos_elem.elem_type as usize]);
    for v in geometry.vertices.chunks_exact(stride) {
        let [x, y, z, _] = unpack(pos_elem.elem_type, &v[pos_off..pos_end])?;
        let p = [x, y, z];
        if !finite3(p) {
            return Err(D3DERR_INVALIDCALL);
        }
        positions.push(p);
    }

    let mut normals = vec![[0.0f32; 3]; nv];
    if let Some(ne) = norm_elem {
        let off = usize::from(ne.offset);
        let end = off + usize::from(TYPE_SIZE[ne.elem_type as usize]);
        for (i, v) in geometry.vertices.chunks_exact(stride).enumerate() {
            let [x, y, z, _] = unpack(ne.elem_type, &v[off..end])?;
            normals[i] = normalize_or([x, y, z], [0.0, 0.0, 1.0]);
        }
    } else {
        for &[i0, i1, i2] in &geometry.faces {
            let p0 = positions[i0 as usize];
            let p1 = positions[i1 as usize];
            let p2 = positions[i2 as usize];
            let fnrm = cross3(sub3(p1, p0), sub3(p2, p0));
            for &idx in &[i0, i1, i2] {
                normals[idx as usize] = add3(normals[idx as usize], fnrm);
            }
        }
        for n in &mut normals {
            *n = normalize_or(*n, [0.0, 0.0, 1.0]);
        }
    }

    if let Some(ue) = uv_elem {
        let off = usize::from(ue.offset);
        let end = off + usize::from(TYPE_SIZE[ue.elem_type as usize]);
        for v in geometry.vertices.chunks_exact(stride) {
            let [u, w, _, _] = unpack(ue.elem_type, &v[off..end])?;
            if !u.is_finite() || !w.is_finite() {
                return Err(D3DERR_INVALIDCALL);
            }
        }
    }

    Ok((positions, normals))
}

unsafe fn read_prt_shape(buf: Interface) -> PrtResult<Shape> {
    let texture = buf.get(6)? != 0;
    let shape = Shape {
        samples: buf.get(3)?,
        coeffs: buf.get(4)?,
        channels: buf.get(5)?,
        width: if texture { buf.get(7)? } else { 0 },
        height: if texture { buf.get(8)? } else { 0 },
    };
    shape.checked_count()?;
    Ok(shape)
}

unsafe fn write_prt_samples(buf: Interface, shape: Shape, values: &[f32]) -> PrtResult {
    let expected = shape.samples as usize * shape.stride();
    if values.len() != expected {
        return Err(D3DERR_INVALIDCALL);
    }
    buf.with_lock(
        10,
        null_mut::<f32>(),
        |p| [0, shape.samples as u64, p as u64, 0],
        |data| {
            checked_range(data, expected, true)?;
            for (i, &v) in values.iter().enumerate() {
                data.add(i).write_unaligned(v);
            }
            Ok(())
        },
    )
}

unsafe fn report_progress(cb: Option<(Callback, f32)>, done: usize, total: usize) -> PrtResult {
    if let Some((callback, _freq)) = cb {
        callback.progress(done, total.max(1))?;
    }
    Ok(())
}

fn sample_points_from_snapshot(
    snap: &SimSnapshot,
    shape: Shape,
) -> PrtResult<Vec<([f32; 3], [f32; 3], [f32; 4], bool)>> {
    if !shape.is_texture() {
        if shape.samples as usize != snap.mesh.positions.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut pts = Vec::with_capacity(snap.mesh.positions.len());
        for i in 0..snap.mesh.positions.len() {
            pts.push((
                snap.mesh.positions[i],
                snap.mesh.normals[i],
                snap.albedo[i],
                true,
            ));
        }
        Ok(pts)
    } else {
        let Some(ref tm) = snap.texels else {
            return Err(D3DERR_INVALIDCALL);
        };
        if tm.width != shape.width || tm.height != shape.height {
            return Err(D3DERR_INVALIDCALL);
        }
        let n = (tm.width as usize) * (tm.height as usize);
        let mut pts = Vec::with_capacity(n);
        for i in 0..n {
            let class = tm.gutter[i];
            let face_idx = tm.faces[i] as usize;
            if class == 0 || face_idx >= snap.mesh.faces.len() {
                pts.push(([0.0; 3], [0.0, 0.0, 1.0], [0.0; 4], false));
                continue;
            }
            let [i0, i1, i2] = snap.mesh.faces[face_idx];
            let [bu, bv] = tm.bary[i];
            let bw = 1.0 - bu - bv;
            let p = add3(
                add3(
                    scale3(snap.mesh.positions[i0 as usize], bw),
                    scale3(snap.mesh.positions[i1 as usize], bu),
                ),
                scale3(snap.mesh.positions[i2 as usize], bv),
            );
            let nrm = if let Some(ref tn) = tm.normals {
                tn[i]
            } else {
                normalize_or(
                    add3(
                        add3(
                            scale3(snap.mesh.normals[i0 as usize], bw),
                            scale3(snap.mesh.normals[i1 as usize], bu),
                        ),
                        scale3(snap.mesh.normals[i2 as usize], bv),
                    ),
                    [0.0, 0.0, 1.0],
                )
            };
            pts.push((p, nrm, tm.albedo[i], true));
        }
        Ok(pts)
    }
}

unsafe fn compute_direct_sh_for_points(
    snap: &SimSnapshot,
    points: &[([f32; 3], [f32; 3], [f32; 4], bool)],
    order: u32,
    channels: u32,
    zbias: f32,
) -> PrtResult<Vec<f32>> {
    let coeffs = (order * order) as usize;
    let stride = coeffs * channels as usize;
    let mut out = vec![0.0f32; points.len() * stride];
    let local_dirs = sample_directions(snap.num_rays, snap.use_sphere);
    let n_rays = local_dirs.len() as f32;
    let norm_scale = if snap.use_sphere {
        4.0 * PI / n_rays
    } else if snap.use_cosine {
        // Lambertian diffuse transfer divided by PI: uniform sky L_0 = 2*sqrt(PI)
        // dotted with unoccluded unit albedo transfer yields 1.0.
        2.0 / n_rays
    } else {
        2.0 * PI / n_rays
    };
    let step = (points.len() / 8).max(1);
    let blocker_ref = snap.blocker.as_ref();

    for (si, &(pos, nrm, alb, active)) in points.iter().enumerate() {
        if si % step == 0 {
            report_progress(snap.callback, si, points.len())?;
        }
        if !active {
            continue;
        }
        let (t_axis, b_axis, n_axis) = basis_from_normal(nrm);
        let bias = snap.min_t.max(zbias.abs());
        let orig = add3(pos, scale3(n_axis, bias));
        let mut accum = [0.0f32; 36];
        for &ld in &local_dirs {
            let dir = if snap.use_sphere {
                ld
            } else {
                add3(
                    add3(scale3(t_axis, ld[0]), scale3(b_axis, ld[1])),
                    scale3(n_axis, ld[2]),
                )
            };
            let cos_w = if snap.use_cosine {
                dot3(n_axis, dir).max(0.0)
            } else {
                1.0
            };
            if cos_w <= 0.0 {
                continue;
            }
            if !shadow_hit(&snap.mesh, blocker_ref, orig, dir, snap.min_t, snap.max_t) {
                let y = eval_sh(order, dir);
                let w = cos_w * norm_scale;
                for k in 0..coeffs {
                    accum[k] += y[k] * w;
                }
            }
        }
        let base = si * stride;
        for ch in 0..channels as usize {
            let a = alb[ch];
            for k in 0..coeffs {
                out[base + ch * coeffs + k] = accum[k] * a;
            }
        }
    }
    report_progress(snap.callback, points.len(), points.len())?;
    Ok(out)
}

unsafe fn compute_bounce_for_points(
    snap: &SimSnapshot,
    points: &[([f32; 3], [f32; 3], [f32; 4], bool)],
    in_shape: Shape,
    in_data: &[f32],
) -> PrtResult<Vec<f32>> {
    if in_shape.is_texture() || in_shape.samples as usize != snap.mesh.positions.len() {
        return Err(D3DERR_INVALIDCALL);
    }
    let coeffs = in_shape.coeffs as usize;
    let channels = in_shape.channels as usize;
    let stride = coeffs * channels;
    let mut out = vec![0.0f32; points.len() * stride];
    let local_dirs = sample_directions(snap.num_rays, false);
    let norm_scale = 2.0 / local_dirs.len() as f32;
    let step = (points.len() / 8).max(1);

    for (si, &(pos, nrm, alb, active)) in points.iter().enumerate() {
        if si % step == 0 {
            report_progress(snap.callback, si, points.len())?;
        }
        if !active {
            continue;
        }
        let (t_axis, b_axis, n_axis) = basis_from_normal(nrm);
        let orig = add3(pos, scale3(n_axis, snap.min_t));
        let base_out = si * stride;
        for &ld in &local_dirs {
            let dir = add3(
                add3(scale3(t_axis, ld[0]), scale3(b_axis, ld[1])),
                scale3(n_axis, ld[2]),
            );
            let cos_w = dot3(n_axis, dir).max(0.0);
            if cos_w <= 0.0 {
                continue;
            }
            if let Some((fi, u, v, _t)) = closest_hit_triangles(
                &snap.mesh.positions,
                &snap.mesh.faces,
                orig,
                dir,
                snap.min_t,
                snap.max_t,
            ) {
                let [i0, i1, i2] = snap.mesh.faces[fi as usize];
                let w0 = 1.0 - u - v;
                let b0 = i0 as usize * stride;
                let b1 = i1 as usize * stride;
                let b2 = i2 as usize * stride;
                let w = cos_w * norm_scale;
                for ch in 0..channels {
                    let aw = w * alb[ch];
                    let ch_off = ch * coeffs;
                    for k in 0..coeffs {
                        let incoming = w0 * in_data[b0 + ch_off + k]
                            + u * in_data[b1 + ch_off + k]
                            + v * in_data[b2 + ch_off + k];
                        out[base_out + ch_off + k] += incoming * aw;
                    }
                }
            }
        }
    }
    report_progress(snap.callback, points.len(), points.len())?;
    Ok(out)
}

unsafe fn compute_subsurf(
    snap: &SimSnapshot,
    in_shape: Shape,
    in_data: &[f32],
) -> PrtResult<Vec<f32>> {
    if in_shape.is_texture() || in_shape.samples as usize != snap.mesh.positions.len() {
        return Err(D3DERR_INVALIDCALL);
    }
    let Some(mat) = snap.materials.iter().find(|m| m.subsurf != 0) else {
        return Err(D3DERR_INVALIDCALL);
    };
    let nv = snap.mesh.positions.len();
    let coeffs = in_shape.coeffs as usize;
    let channels = in_shape.channels as usize;
    let stride = coeffs * channels;

    // Dual Voronoi-like vertex area (1/3 of incident triangle areas).
    let mut area = vec![0.0f32; nv];
    for &[i0, i1, i2] in &snap.mesh.faces {
        let p0 = snap.mesh.positions[i0 as usize];
        let p1 = snap.mesh.positions[i1 as usize];
        let p2 = snap.mesh.positions[i2 as usize];
        let tri_area = 0.5 * len3(cross3(sub3(p1, p0), sub3(p2, p0)));
        let share = tri_area / 3.0;
        area[i0 as usize] += share;
        area[i1 as usize] += share;
        area[i2 as usize] += share;
    }

    // Jensen 2001 dipole diffusion BSSRDF parameters per channel.
    let eta = mat.relative_ior.max(1.0);
    let fdr = -1.440 / (eta * eta) + 0.710 / eta + 0.668 + 0.0636 * eta;
    let a_term = (1.0 + fdr) / (1.0 - fdr).max(1e-4);
    let scale = snap.length_scale.max(1e-4);
    let mut out = vec![0.0f32; nv * stride];
    let step = (nv / 8).max(1);

    for i in 0..nv {
        if i % step == 0 {
            report_progress(snap.callback, i, nv)?;
        }
        let pi = snap.mesh.positions[i];
        let base_out = i * stride;
        for ch in 0..channels {
            let sigma_a = mat.absorption[ch].max(1e-5);
            let sigma_sp = mat.reduced_scattering[ch].max(1e-5);
            let sigma_tp = sigma_a + sigma_sp;
            let alpha_p = sigma_sp / sigma_tp;
            let sigma_tr = (3.0 * sigma_a * sigma_tp).sqrt();
            let z_r = 1.0 / sigma_tp;
            let z_v = z_r * (1.0 + 4.0 * a_term / 3.0);
            let ch_off = ch * coeffs;
            for j in 0..nv {
                if area[j] <= 0.0 {
                    continue;
                }
                let r = len3(sub3(pi, snap.mesh.positions[j])) * scale;
                let d_r = (r * r + z_r * z_r).sqrt();
                let d_v = (r * r + z_v * z_v).sqrt();
                let term_r = z_r * (1.0 + sigma_tr * d_r) * (-sigma_tr * d_r).exp()
                    / (d_r * d_r * d_r).max(1e-12);
                let term_v = z_v * (1.0 + sigma_tr * d_v) * (-sigma_tr * d_v).exp()
                    / (d_v * d_v * d_v).max(1e-12);
                let rd = (alpha_p / (4.0 * PI)) * (term_r + term_v);
                let w = rd * area[j] * scale * scale;
                if w <= 0.0 || !w.is_finite() {
                    continue;
                }
                let base_j = j * stride + ch_off;
                for k in 0..coeffs {
                    out[base_out + ch_off + k] += in_data[base_j + k] * w;
                }
            }
        }
    }
    report_progress(snap.callback, nv, nv)?;
    Ok(out)
}

unsafe fn read_texture_rgba(texture: *mut c_void) -> PrtResult<([u32; 2], Vec<[f32; 4]>)> {
    let level = TextureLevel::describe(texture, 0)?;
    if level.layout.format.rgb == Channel::Index {
        return Err(D3DERR_INVALIDCALL);
    }
    let out_fmt = Format::layout(D3DFMT_A32B32G32R32F).ok_or(D3DERR_INVALIDCALL)?;
    let [w, h] = level.dimensions;
    let pixels = level.map(texture, 0, true, |p, span, rect| {
        let px = Pixels {
            layout: level.layout,
            rect,
            pitch: span.row,
            data: span.snapshot(p)?,
        };
        let transfer = Transfer::new(&px, out_fmt, [[0; 4]; 256], NONE, 0)?;
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(w as usize * h as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        for y in 0..h as usize {
            for x in 0..w as usize {
                rgba.push(transfer.sample(x, y));
            }
        }
        Ok(rgba)
    })?;
    Ok(([w, h], pixels))
}

unsafe fn lock_engine<'a>(this: EngineObj) -> PrtResult<MutexGuard<'a, Engine>> {
    if this.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner()))
}

unsafe extern "win64" fn query_engine(
    this: EngineObj,
    iid: *const Guid,
    out: *mut This,
) -> HRESULT {
    if !iid.is_null() && checked_range(iid, 1, false).is_err() {
        return E_POINTER;
    }
    if !out.is_null() && checked_range(out, 1, true).is_err() {
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID_PRT_ENGINE])
}

unsafe extern "win64" fn set_mesh_materials(
    this: EngineObj,
    materials: *const *const ShMaterial,
    num_meshes: u32,
    num_channels: u32,
    set_albedo: BOOL,
    length_scale: f32,
) -> HRESULT {
    run(|| {
        if !matches!(num_channels, 1 | 3) || !length_scale.is_finite() || length_scale <= 0.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        if num_meshes == 0 || materials.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        checked_range(materials, num_meshes as usize, false)?;
        let mut list = Vec::new();
        list.try_reserve_exact(num_meshes as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..num_meshes as usize {
            let mp = materials.add(i).read_unaligned();
            checked_range(mp, 1, false)?;
            let m = mp.read_unaligned();
            if !finite4(m.diffuse)
                || !finite4(m.absorption)
                || !finite4(m.reduced_scattering)
                || !m.relative_ior.is_finite()
                || (m.mirror != 0 && m.subsurf != 0)
            {
                crate::report_boundary_nan(
                    "ID3DXPRTEngine::SetMeshMaterials",
                    mp as usize,
                    size_of::<ShMaterial>(),
                    "non-finite material",
                );
                return Err(D3DERR_INVALIDCALL);
            }
            list.push(m);
        }
        let mut eng = lock_engine(this)?;
        if set_albedo != 0 {
            let mut touched = vec![false; eng.positions.len()];
            for fi in 0..eng.geometry.faces.len() {
                let [i0, i1, i2] = eng.geometry.faces[fi];
                let subset = eng.geometry.attributes[fi] as usize;
                let mat = list.get(subset).or_else(|| list.first()).copied().unwrap_or_default();
                let color = if num_channels == 1 {
                    [mat.diffuse[0], mat.diffuse[0], mat.diffuse[0], 1.0]
                } else {
                    [mat.diffuse[0], mat.diffuse[1], mat.diffuse[2], mat.diffuse[3]]
                };
                for &vi in &[i0, i1, i2] {
                    if !touched[vi as usize] {
                        eng.vertex_albedo[vi as usize] = color;
                        touched[vi as usize] = true;
                    }
                }
            }
        }
        eng.materials = list;
        eng.length_scale = length_scale;
        Ok(())
    })
}
crate::win64_bridge!(fn set_mesh_materials(EngineObj, *const *const ShMaterial, u32, u32, BOOL, f32) -> HRESULT);

unsafe extern "win64" fn set_per_vertex_albedo(
    this: EngineObj,
    data_in: *const u8,
    num_channels: u32,
    stride: u32,
) -> HRESULT {
    run(|| {
        if data_in.is_null() || !matches!(num_channels, 1 | 3) {
            return Err(D3DERR_INVALIDCALL);
        }
        let min_stride = num_channels as usize * size_of::<f32>();
        let stride = stride as usize;
        if stride < min_stride {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut eng = lock_engine(this)?;
        let nv = eng.positions.len();
        let total_bytes = (nv - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(min_stride))
            .ok_or(D3DERR_INVALIDCALL)?;
        checked_range(data_in, total_bytes, false)?;
        let mut next = Vec::new();
        next.try_reserve_exact(nv).map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..nv {
            let base = data_in.add(i * stride).cast::<f32>();
            let r = base.read_unaligned();
            let (g, b) = if num_channels == 3 {
                (base.add(1).read_unaligned(), base.add(2).read_unaligned())
            } else {
                (r, r)
            };
            let c = [r, g, b, 1.0];
            if !finite4(c) {
                return Err(D3DERR_INVALIDCALL);
            }
            next.push(c);
        }
        eng.vertex_albedo = next;
        Ok(())
    })
}

unsafe extern "win64" fn set_per_texel_albedo(
    this: EngineObj,
    albedo_texture: *mut c_void,
    num_channels: u32,
    gh: *mut c_void,
) -> HRESULT {
    run(|| {
        if albedo_texture.is_null() || gh.is_null() || !matches!(num_channels, 1 | 3) {
            return Err(D3DERR_INVALIDCALL);
        }
        let ([w, h], mut rgba) = read_texture_rgba(albedo_texture)?;
        let helper = Interface(gh);
        let gw = helper.get(3)?;
        let gh_h = helper.get(4)?;
        if (gw, gh_h) != (w, h) {
            return Err(D3DERR_INVALIDCALL);
        }
        let n = (w as usize).checked_mul(h as usize).ok_or(E_OUTOFMEMORY)?;
        let mut faces = vec![0u32; n];
        let mut bary = vec![D3DXVECTOR2::default(); n];
        let mut gutter = vec![0u8; n];
        helper.request(9, [faces.as_mut_ptr() as u64, 0, 0, 0])?;
        helper.request(10, [bary.as_mut_ptr() as u64, 0, 0, 0])?;
        helper.request(12, [gutter.as_mut_ptr() as u64, 0, 0, 0])?;
        if num_channels == 1 {
            for px in &mut rgba {
                *px = [px[0], px[0], px[0], 1.0];
            }
        }
        let bary_arr = bary.into_iter().map(|b| [b.x, b.y]).collect();
        let mut eng = lock_engine(this)?;
        let existing_normals = eng.texels.as_ref().and_then(|t| {
            if t.width == w && t.height == h {
                t.normals.clone()
            } else {
                None
            }
        });
        eng.texels = Some(TexelMap {
            width: w,
            height: h,
            faces,
            bary: bary_arr,
            gutter,
            albedo: rgba,
            normals: existing_normals,
        });
        Ok(())
    })
}

unsafe extern "win64" fn get_vertex_albedo(
    this: EngineObj,
    vert_colors: *mut D3DXCOLOR,
    num_verts: u32,
) -> HRESULT {
    run(|| {
        if vert_colors.is_null() || num_verts == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let eng = lock_engine(this)?;
        if num_verts as usize != eng.vertex_albedo.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        checked_range(vert_colors, num_verts as usize, true)?;
        for (i, &c) in eng.vertex_albedo.iter().enumerate() {
            vert_colors.add(i).write_unaligned(D3DXCOLOR {
                r: c[0],
                g: c[1],
                b: c[2],
                a: c[3],
            });
        }
        Ok(())
    })
}

unsafe extern "win64" fn set_per_texel_normals(
    this: EngineObj,
    normal_texture: *mut c_void,
) -> HRESULT {
    run(|| {
        if normal_texture.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let ([w, h], rgba) = read_texture_rgba(normal_texture)?;
        let mut eng = lock_engine(this)?;
        let Some(ref mut tm) = eng.texels else {
            return Err(D3DERR_INVALIDCALL);
        };
        if (tm.width, tm.height) != (w, h) {
            return Err(D3DERR_INVALIDCALL);
        }
        let normals = rgba
            .into_iter()
            .map(|c| normalize_or([c[0] * 2.0 - 1.0, c[1] * 2.0 - 1.0, c[2] * 2.0 - 1.0], [0.0, 0.0, 1.0]))
            .collect();
        tm.normals = Some(normals);
        Ok(())
    })
}

unsafe extern "win64" fn extract_per_vertex_albedo(
    this: EngineObj,
    mesh: *mut c_void,
    usage: u32,
    num_channels: u32,
) -> HRESULT {
    run(|| {
        if mesh.is_null() || !matches!(num_channels, 1 | 3) || usage > 13 {
            return Err(D3DERR_INVALIDCALL);
        }
        let geom = Geometry::read_base(Mesh(mesh))?;
        let stride = geom.layout.stride;
        let nv = geom.vertices.len() / stride;
        let elem = geom
            .layout
            .attributes()
            .iter()
            .copied()
            .find(|e| e.stream == 0 && u32::from(e.usage) == usage && e.usage_index == 0 && e.method == 0)
            .ok_or(D3DERR_INVALIDCALL)?;
        let off = usize::from(elem.offset);
        let end = off + usize::from(TYPE_SIZE[elem.elem_type as usize]);
        let mut eng = lock_engine(this)?;
        if nv != eng.positions.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut next = Vec::new();
        next.try_reserve_exact(nv).map_err(|_| E_OUTOFMEMORY)?;
        for v in geom.vertices.chunks_exact(stride) {
            let [r, g, b, a] = unpack(elem.elem_type, &v[off..end])?;
            let c = if num_channels == 1 {
                [r, r, r, 1.0]
            } else {
                [r, g, b, a]
            };
            if !finite4(c) {
                return Err(D3DERR_INVALIDCALL);
            }
            next.push(c);
        }
        eng.vertex_albedo = next;
        Ok(())
    })
}

unsafe extern "win64" fn resample_buffer(
    this: EngineObj,
    buffer_in: *mut c_void,
    buffer_out: *mut c_void,
) -> HRESULT {
    run(|| {
        if buffer_in.is_null() || buffer_out.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let (in_shape, in_data) = read_samples(Interface(buffer_in))?;
        let out_shape = read_prt_shape(Interface(buffer_out))?;
        if in_shape.coeffs != out_shape.coeffs || in_shape.channels != out_shape.channels {
            return Err(D3DERR_INVALIDCALL);
        }
        let snap = lock_engine(this)?.snapshot();
        let stride = in_shape.stride();
        let out_data = if !in_shape.is_texture() && !out_shape.is_texture() {
            if in_shape.samples != out_shape.samples {
                return Err(D3DERR_INVALIDCALL);
            }
            in_data
        } else if !in_shape.is_texture() && out_shape.is_texture() {
            let Some(ref tm) = snap.texels else {
                return Err(D3DERR_INVALIDCALL);
            };
            if in_shape.samples as usize != snap.mesh.positions.len()
                || (tm.width, tm.height) != (out_shape.width, out_shape.height)
            {
                return Err(D3DERR_INVALIDCALL);
            }
            let mut out = vec![0.0f32; out_shape.samples as usize * stride];
            for i in 0..out_shape.samples as usize {
                let fi = tm.faces[i] as usize;
                if tm.gutter[i] == 0 || fi >= snap.mesh.faces.len() {
                    continue;
                }
                let [i0, i1, i2] = snap.mesh.faces[fi];
                let [u, v] = tm.bary[i];
                let w0 = 1.0 - u - v;
                for k in 0..stride {
                    out[i * stride + k] = w0 * in_data[i0 as usize * stride + k]
                        + u * in_data[i1 as usize * stride + k]
                        + v * in_data[i2 as usize * stride + k];
                }
            }
            out
        } else if in_shape.is_texture() && !out_shape.is_texture() {
            let Some(ref tm) = snap.texels else {
                return Err(D3DERR_INVALIDCALL);
            };
            if out_shape.samples as usize != snap.mesh.positions.len()
                || (tm.width, tm.height) != (in_shape.width, in_shape.height)
            {
                return Err(D3DERR_INVALIDCALL);
            }
            let nv = snap.mesh.positions.len();
            let mut accum = vec![0.0f32; nv * stride];
            let mut weights = vec![0.0f32; nv];
            for i in 0..in_shape.samples as usize {
                let fi = tm.faces[i] as usize;
                if tm.gutter[i] == 0 || fi >= snap.mesh.faces.len() {
                    continue;
                }
                let [i0, i1, i2] = snap.mesh.faces[fi];
                let [u, v] = tm.bary[i];
                let w = [1.0 - u - v, u, v];
                for (&vi, &wi) in [i0, i1, i2].iter().zip(&w) {
                    if wi <= 0.0 {
                        continue;
                    }
                    weights[vi as usize] += wi;
                    for k in 0..stride {
                        accum[vi as usize * stride + k] += wi * in_data[i * stride + k];
                    }
                }
            }
            for vi in 0..nv {
                if weights[vi] > 0.0 {
                    for k in 0..stride {
                        accum[vi * stride + k] /= weights[vi];
                    }
                }
            }
            accum
        } else if (in_shape.width, in_shape.height) == (out_shape.width, out_shape.height) {
            in_data
        } else {
            return Err(D3DERR_INVALIDCALL);
        };
        write_prt_samples(Interface(buffer_out), out_shape, &out_data)
    })
}

unsafe extern "win64" fn get_adapted_mesh(
    this: EngineObj,
    device: *mut c_void,
    face_remap: *mut u32,
    vert_remap: *mut u32,
    vert_weights: *mut f32,
    out_mesh: *mut *mut c_void,
) -> HRESULT {
    run(|| {
        if !out_mesh.is_null() {
            checked_range(out_mesh, 1, true)?;
            write_null_out(out_mesh);
        }
        if device.is_null() || out_mesh.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let (geom, f_remap, v_remap, v_weights) = {
            let eng = lock_engine(this)?;
            (
                Geometry {
                    layout: eng.geometry.layout,
                    vertices: eng.geometry.vertices.clone(),
                    faces: eng.geometry.faces.clone(),
                    attributes: eng.geometry.attributes.clone(),
                    options: eng.geometry.options,
                },
                eng.face_remap.clone(),
                eng.vert_remap.clone(),
                eng.vert_weights.clone(),
            )
        };
        if !face_remap.is_null() {
            checked_range(face_remap, f_remap.len(), true)?;
        }
        if !vert_remap.is_null() {
            checked_range(vert_remap, v_remap.len() * 3, true)?;
        }
        if !vert_weights.is_null() {
            checked_range(vert_weights, v_weights.len() * 3, true)?;
        }
        let created = geom.create(device, geom.options)?;
        if !face_remap.is_null() {
            for (i, &f) in f_remap.iter().enumerate() {
                face_remap.add(i).write_unaligned(f);
            }
        }
        if !vert_remap.is_null() {
            for (i, &vr) in v_remap.iter().enumerate() {
                for j in 0..3 {
                    vert_remap.add(i * 3 + j).write_unaligned(vr[j]);
                }
            }
        }
        if !vert_weights.is_null() {
            for (i, &vw) in v_weights.iter().enumerate() {
                for j in 0..3 {
                    vert_weights.add(i * 3 + j).write_unaligned(vw[j]);
                }
            }
        }
        out_mesh.write_unaligned(created.into_raw());
        Ok(())
    })
}

unsafe extern "win64" fn get_num_verts(this: EngineObj) -> u32 {
    lock_engine(this).map_or(0, |e| e.positions.len() as u32)
}

unsafe extern "win64" fn get_num_faces(this: EngineObj) -> u32 {
    lock_engine(this).map_or(0, |e| e.geometry.faces.len() as u32)
}

unsafe extern "win64" fn set_min_max_intersection(
    this: EngineObj,
    min_t: f32,
    max_t: f32,
) -> HRESULT {
    run(|| {
        if !min_t.is_finite() || !max_t.is_finite() || min_t < 0.0 || max_t <= min_t {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut eng = lock_engine(this)?;
        eng.min_t = min_t;
        eng.max_t = max_t;
        Ok(())
    })
}
crate::win64_bridge!(fn set_min_max_intersection(EngineObj, f32, f32) -> HRESULT);

unsafe extern "win64" fn robust_mesh_refine(
    this: EngineObj,
    min_edge_length: f32,
    max_subdiv: u32,
) -> HRESULT {
    run(|| lock_engine(this)?.refine(min_edge_length, max_subdiv))
}
crate::win64_bridge!(fn robust_mesh_refine(EngineObj, f32, u32) -> HRESULT);

unsafe extern "win64" fn set_sampling_info(
    this: EngineObj,
    num_rays: u32,
    use_sphere: BOOL,
    use_cosine: BOOL,
    adaptive: BOOL,
    adaptive_thresh: f32,
) -> HRESULT {
    run(|| {
        if num_rays == 0 || num_rays > MAX_RAYS || !adaptive_thresh.is_finite() || adaptive_thresh < 0.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut eng = lock_engine(this)?;
        eng.num_rays = num_rays;
        eng.use_sphere = use_sphere != 0;
        eng.use_cosine = use_cosine != 0;
        eng.adaptive = adaptive != 0;
        eng.adaptive_thresh = adaptive_thresh;
        Ok(())
    })
}
crate::win64_bridge!(fn set_sampling_info(EngineObj, u32, BOOL, BOOL, BOOL, f32) -> HRESULT);

unsafe extern "win64" fn compute_direct_lighting_sh(
    this: EngineObj,
    sh_order: u32,
    data_out: *mut c_void,
) -> HRESULT {
    run(|| {
        if !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&sh_order) || data_out.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let out_if = Interface(data_out);
        let shape = read_prt_shape(out_if)?;
        if shape.coeffs != sh_order * sh_order {
            return Err(D3DERR_INVALIDCALL);
        }
        let snap = {
            let eng = lock_engine(this)?;
            let _ = (eng.adaptive, eng.adaptive_thresh);
            eng.snapshot()
        };
        let pts = sample_points_from_snapshot(&snap, shape)?;
        let values = compute_direct_sh_for_points(&snap, &pts, sh_order, shape.channels, 0.0)?;
        write_prt_samples(out_if, shape, &values)
    })
}

unsafe extern "win64" fn compute_direct_lighting_sh_adaptive(
    this: EngineObj,
    sh_order: u32,
    adaptive_thresh: f32,
    min_edge_length: f32,
    max_subdiv: u32,
    data_out: *mut c_void,
) -> HRESULT {
    run(|| {
        if !adaptive_thresh.is_finite()
            || adaptive_thresh < 0.0
            || !min_edge_length.is_finite()
            || min_edge_length < 0.0
            || !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&sh_order)
            || data_out.is_null()
        {
            return Err(D3DERR_INVALIDCALL);
        }
        if max_subdiv > 0 && min_edge_length > 0.0 {
            lock_engine(this)?.refine(min_edge_length, max_subdiv)?;
        }
        let out_if = Interface(data_out);
        let snap = lock_engine(this)?.snapshot();
        let mut shape = read_prt_shape(out_if)?;
        if !shape.is_texture() && shape.samples as usize != snap.mesh.positions.len() {
            out_if.request(9, [snap.mesh.positions.len() as u64, 0, 0, 0])?;
            shape = read_prt_shape(out_if)?;
        }
        if shape.coeffs != sh_order * sh_order {
            return Err(D3DERR_INVALIDCALL);
        }
        let pts = sample_points_from_snapshot(&snap, shape)?;
        let values = compute_direct_sh_for_points(&snap, &pts, sh_order, shape.channels, 0.0)?;
        write_prt_samples(out_if, shape, &values)
    })
}
crate::win64_bridge!(fn compute_direct_lighting_sh_adaptive(EngineObj, u32, f32, f32, u32, *mut c_void) -> HRESULT);

unsafe extern "win64" fn compute_direct_lighting_sh_gpu(
    this: EngineObj,
    device: *mut c_void,
    flags: u32,
    sh_order: u32,
    zbias: f32,
    zangle_bias: f32,
    data_out: *mut c_void,
) -> HRESULT {
    run(|| {
        if device.is_null()
            || flags & !GPU_SIM_MASK != 0
            || !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&sh_order)
            || !zbias.is_finite()
            || !zangle_bias.is_finite()
            || data_out.is_null()
        {
            return Err(D3DERR_INVALIDCALL);
        }
        // Validate device vtable is callable (QueryInterface slot 0).
        checked_method(device, 0)?;
        let out_if = Interface(data_out);
        let shape = read_prt_shape(out_if)?;
        if shape.coeffs != sh_order * sh_order {
            return Err(D3DERR_INVALIDCALL);
        }
        let snap = lock_engine(this)?.snapshot();
        let pts = sample_points_from_snapshot(&snap, shape)?;
        let values = compute_direct_sh_for_points(&snap, &pts, sh_order, shape.channels, zbias)?;
        write_prt_samples(out_if, shape, &values)
    })
}
crate::win64_bridge!(fn compute_direct_lighting_sh_gpu(EngineObj, *mut c_void, u32, u32, f32, f32, *mut c_void) -> HRESULT);

unsafe extern "win64" fn compute_ss(
    this: EngineObj,
    data_in: *mut c_void,
    data_out: *mut c_void,
    data_total: *mut c_void,
) -> HRESULT {
    run(|| {
        if data_in.is_null() || data_out.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let (in_shape, in_data) = read_samples(Interface(data_in))?;
        let out_if = Interface(data_out);
        let out_shape = read_prt_shape(out_if)?;
        if (out_shape.samples, out_shape.coeffs, out_shape.channels, out_shape.is_texture())
            != (in_shape.samples, in_shape.coeffs, in_shape.channels, in_shape.is_texture())
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let snap = {
            let mut eng = lock_engine(this)?;
            eng.ss_cached = true;
            eng.snapshot()
        };
        let ss = compute_subsurf(&snap, in_shape, &in_data)?;
        write_prt_samples(out_if, out_shape, &ss)?;
        if !data_total.is_null() {
            let tot_if = Interface(data_total);
            let tot_shape = read_prt_shape(tot_if)?;
            if (tot_shape.samples, tot_shape.coeffs, tot_shape.channels)
                != (in_shape.samples, in_shape.coeffs, in_shape.channels)
            {
                return Err(D3DERR_INVALIDCALL);
            }
            let total: Vec<f32> = in_data.iter().zip(&ss).map(|(a, b)| a + b).collect();
            write_prt_samples(tot_if, tot_shape, &total)?;
        }
        Ok(())
    })
}

unsafe extern "win64" fn compute_ss_adaptive(
    this: EngineObj,
    data_in: *mut c_void,
    adaptive_thresh: f32,
    min_edge_length: f32,
    max_subdiv: u32,
    data_out: *mut c_void,
    data_total: *mut c_void,
) -> HRESULT {
    if !adaptive_thresh.is_finite()
        || adaptive_thresh < 0.0
        || !min_edge_length.is_finite()
        || min_edge_length < 0.0
    {
        return D3DERR_INVALIDCALL;
    }
    let _ = max_subdiv;
    compute_ss(this, data_in, data_out, data_total)
}
crate::win64_bridge!(fn compute_ss_adaptive(EngineObj, *mut c_void, f32, f32, u32, *mut c_void, *mut c_void) -> HRESULT);

unsafe extern "win64" fn compute_bounce(
    this: EngineObj,
    data_in: *mut c_void,
    data_out: *mut c_void,
    data_total: *mut c_void,
) -> HRESULT {
    run(|| {
        if data_in.is_null() || data_out.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let (in_shape, in_data) = read_samples(Interface(data_in))?;
        let out_if = Interface(data_out);
        let out_shape = read_prt_shape(out_if)?;
        if (out_shape.samples, out_shape.coeffs, out_shape.channels, out_shape.is_texture())
            != (in_shape.samples, in_shape.coeffs, in_shape.channels, in_shape.is_texture())
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let snap = {
            let mut eng = lock_engine(this)?;
            eng.bounce_cached = true;
            eng.snapshot()
        };
        let pts = sample_points_from_snapshot(&snap, out_shape)?;
        let bounce = compute_bounce_for_points(&snap, &pts, in_shape, &in_data)?;
        write_prt_samples(out_if, out_shape, &bounce)?;
        if !data_total.is_null() {
            let tot_if = Interface(data_total);
            let tot_shape = read_prt_shape(tot_if)?;
            if (tot_shape.samples, tot_shape.coeffs, tot_shape.channels)
                != (in_shape.samples, in_shape.coeffs, in_shape.channels)
            {
                return Err(D3DERR_INVALIDCALL);
            }
            let total: Vec<f32> = in_data.iter().zip(&bounce).map(|(a, b)| a + b).collect();
            write_prt_samples(tot_if, tot_shape, &total)?;
        }
        Ok(())
    })
}

unsafe extern "win64" fn compute_bounce_adaptive(
    this: EngineObj,
    data_in: *mut c_void,
    adaptive_thresh: f32,
    min_edge_length: f32,
    max_subdiv: u32,
    data_out: *mut c_void,
    data_total: *mut c_void,
) -> HRESULT {
    if !adaptive_thresh.is_finite()
        || adaptive_thresh < 0.0
        || !min_edge_length.is_finite()
        || min_edge_length < 0.0
    {
        return D3DERR_INVALIDCALL;
    }
    let _ = max_subdiv;
    compute_bounce(this, data_in, data_out, data_total)
}
crate::win64_bridge!(fn compute_bounce_adaptive(EngineObj, *mut c_void, f32, f32, u32, *mut c_void, *mut c_void) -> HRESULT);

unsafe extern "win64" fn compute_volume_samples_direct_sh(
    this: EngineObj,
    sh_order_in: u32,
    sh_order_out: u32,
    num_vol_samples: u32,
    sample_locs: *const D3DXVECTOR3,
    data_out: *mut c_void,
) -> HRESULT {
    run(|| {
        if !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&sh_order_in)
            || !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&sh_order_out)
            || num_vol_samples == 0
            || sample_locs.is_null()
            || data_out.is_null()
        {
            return Err(D3DERR_INVALIDCALL);
        }
        checked_range(sample_locs, num_vol_samples as usize, false)?;
        let out_if = Interface(data_out);
        let shape = read_prt_shape(out_if)?;
        let n_in = (sh_order_in * sh_order_in) as usize;
        let n_out = (sh_order_out * sh_order_out) as usize;
        if shape.samples != num_vol_samples || shape.coeffs as usize != n_in * n_out {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut locs = Vec::new();
        locs.try_reserve_exact(num_vol_samples as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..num_vol_samples as usize {
            let v = sample_locs.add(i).read_unaligned();
            let p = [v.x, v.y, v.z];
            if !finite3(p) {
                return Err(D3DERR_INVALIDCALL);
            }
            locs.push(p);
        }
        let snap = lock_engine(this)?.snapshot();
        let dirs = sample_directions(snap.num_rays, true);
        let w = 4.0 * PI / dirs.len() as f32;
        let stride = shape.stride();
        let coeffs = shape.coeffs as usize;
        let mut out = vec![0.0f32; num_vol_samples as usize * stride];
        let blocker_ref = snap.blocker.as_ref();

        for (si, &pos) in locs.iter().enumerate() {
            let mut mat = vec![0.0f32; coeffs];
            for &d in &dirs {
                if !shadow_hit(&snap.mesh, blocker_ref, pos, d, snap.min_t, snap.max_t) {
                    let y_in = eval_sh(sh_order_in, d);
                    let y_out = eval_sh(sh_order_out, d);
                    for o in 0..n_out {
                        let yo = y_out[o] * w;
                        for k in 0..n_in {
                            mat[o * n_in + k] += yo * y_in[k];
                        }
                    }
                }
            }
            let base = si * stride;
            for ch in 0..shape.channels as usize {
                out[base + ch * coeffs..base + (ch + 1) * coeffs].copy_from_slice(&mat);
            }
        }
        write_prt_samples(out_if, shape, &out)
    })
}

unsafe extern "win64" fn compute_volume_samples(
    this: EngineObj,
    surf_data_in: *mut c_void,
    sh_order: u32,
    num_vol_samples: u32,
    sample_locs: *const D3DXVECTOR3,
    data_out: *mut c_void,
) -> HRESULT {
    run(|| {
        if surf_data_in.is_null()
            || !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&sh_order)
            || num_vol_samples == 0
            || sample_locs.is_null()
            || data_out.is_null()
        {
            return Err(D3DERR_INVALIDCALL);
        }
        checked_range(sample_locs, num_vol_samples as usize, false)?;
        let (in_shape, in_data) = read_samples(Interface(surf_data_in))?;
        let out_if = Interface(data_out);
        let out_shape = read_prt_shape(out_if)?;
        let n_in = in_shape.coeffs as usize;
        let n_out = (sh_order * sh_order) as usize;
        if out_shape.samples != num_vol_samples
            || out_shape.channels != in_shape.channels
            || out_shape.coeffs as usize != n_in * n_out
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut locs = Vec::new();
        locs.try_reserve_exact(num_vol_samples as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..num_vol_samples as usize {
            let v = sample_locs.add(i).read_unaligned();
            let p = [v.x, v.y, v.z];
            if !finite3(p) {
                return Err(D3DERR_INVALIDCALL);
            }
            locs.push(p);
        }
        let snap = lock_engine(this)?.snapshot();
        if in_shape.samples as usize != snap.mesh.positions.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        let dirs = sample_directions(snap.num_rays, true);
        let w = 4.0 * PI / dirs.len() as f32;
        let in_stride = in_shape.stride();
        let out_stride = out_shape.stride();
        let out_coeffs = out_shape.coeffs as usize;
        let mut out = vec![0.0f32; num_vol_samples as usize * out_stride];

        for (si, &pos) in locs.iter().enumerate() {
            let base = si * out_stride;
            for &d in &dirs {
                if let Some((fi, u, v, _t)) = closest_hit_triangles(
                    &snap.mesh.positions,
                    &snap.mesh.faces,
                    pos,
                    d,
                    snap.min_t,
                    snap.max_t,
                ) {
                    let y_out = eval_sh(sh_order, d);
                    let [i0, i1, i2] = snap.mesh.faces[fi as usize];
                    let w0 = 1.0 - u - v;
                    let b0 = i0 as usize * in_stride;
                    let b1 = i1 as usize * in_stride;
                    let b2 = i2 as usize * in_stride;
                    for ch in 0..out_shape.channels as usize {
                        let in_ch = ch * n_in;
                        let out_ch = base + ch * out_coeffs;
                        for o in 0..n_out {
                            let yo = y_out[o] * w;
                            for k in 0..n_in {
                                let surf_val = w0 * in_data[b0 + in_ch + k]
                                    + u * in_data[b1 + in_ch + k]
                                    + v * in_data[b2 + in_ch + k];
                                out[out_ch + o * n_in + k] += yo * surf_val;
                            }
                        }
                    }
                }
            }
        }
        write_prt_samples(out_if, out_shape, &out)
    })
}

unsafe extern "win64" fn compute_surf_samples_direct_sh(
    this: EngineObj,
    sh_order: u32,
    num_samples: u32,
    sample_locs: *const D3DXVECTOR3,
    sample_norms: *const D3DXVECTOR3,
    data_out: *mut c_void,
) -> HRESULT {
    run(|| {
        if !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&sh_order)
            || num_samples == 0
            || sample_locs.is_null()
            || sample_norms.is_null()
            || data_out.is_null()
        {
            return Err(D3DERR_INVALIDCALL);
        }
        checked_range(sample_locs, num_samples as usize, false)?;
        checked_range(sample_norms, num_samples as usize, false)?;
        let out_if = Interface(data_out);
        let shape = read_prt_shape(out_if)?;
        if shape.samples != num_samples || shape.coeffs != sh_order * sh_order {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut pts = Vec::new();
        pts.try_reserve_exact(num_samples as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..num_samples as usize {
            let p = sample_locs.add(i).read_unaligned();
            let n = sample_norms.add(i).read_unaligned();
            let pv = [p.x, p.y, p.z];
            let nv = [n.x, n.y, n.z];
            if !finite3(pv) || !finite3(nv) {
                return Err(D3DERR_INVALIDCALL);
            }
            pts.push((pv, normalize_or(nv, [0.0, 0.0, 1.0]), [1.0; 4], true));
        }
        let snap = lock_engine(this)?.snapshot();
        let values = compute_direct_sh_for_points(&snap, &pts, sh_order, shape.channels, 0.0)?;
        write_prt_samples(out_if, shape, &values)
    })
}

unsafe extern "win64" fn compute_surf_samples_bounce(
    this: EngineObj,
    surf_data_in: *mut c_void,
    num_samples: u32,
    sample_locs: *const D3DXVECTOR3,
    sample_norms: *const D3DXVECTOR3,
    data_out: *mut c_void,
    data_total: *mut c_void,
) -> HRESULT {
    run(|| {
        if surf_data_in.is_null()
            || num_samples == 0
            || sample_locs.is_null()
            || sample_norms.is_null()
            || data_out.is_null()
        {
            return Err(D3DERR_INVALIDCALL);
        }
        checked_range(sample_locs, num_samples as usize, false)?;
        checked_range(sample_norms, num_samples as usize, false)?;
        let (in_shape, in_data) = read_samples(Interface(surf_data_in))?;
        let out_if = Interface(data_out);
        let out_shape = read_prt_shape(out_if)?;
        if out_shape.samples != num_samples
            || out_shape.coeffs != in_shape.coeffs
            || out_shape.channels != in_shape.channels
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut pts = Vec::new();
        pts.try_reserve_exact(num_samples as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..num_samples as usize {
            let p = sample_locs.add(i).read_unaligned();
            let n = sample_norms.add(i).read_unaligned();
            let pv = [p.x, p.y, p.z];
            let nv = [n.x, n.y, n.z];
            if !finite3(pv) || !finite3(nv) {
                return Err(D3DERR_INVALIDCALL);
            }
            pts.push((pv, normalize_or(nv, [0.0, 0.0, 1.0]), [1.0; 4], true));
        }
        let snap = lock_engine(this)?.snapshot();
        let bounce = compute_bounce_for_points(&snap, &pts, in_shape, &in_data)?;
        write_prt_samples(out_if, out_shape, &bounce)?;
        if !data_total.is_null() {
            let tot_if = Interface(data_total);
            let tot_shape = read_prt_shape(tot_if)?;
            if (tot_shape.samples, tot_shape.coeffs, tot_shape.channels)
                != (out_shape.samples, out_shape.coeffs, out_shape.channels)
            {
                return Err(D3DERR_INVALIDCALL);
            }
            // If direct surface sample buffer isn't supplied separately, copy bounce into total.
            write_prt_samples(tot_if, tot_shape, &bounce)?;
        }
        Ok(())
    })
}

unsafe extern "win64" fn free_ss_data(this: EngineObj) -> HRESULT {
    run(|| {
        let mut eng = lock_engine(this)?;
        if eng.ss_cached {
            eng.ss_cached = false;
        }
        Ok(())
    })
}

unsafe extern "win64" fn free_bounce_data(this: EngineObj) -> HRESULT {
    run(|| {
        let mut eng = lock_engine(this)?;
        if eng.bounce_cached {
            eng.bounce_cached = false;
        }
        Ok(())
    })
}

unsafe extern "win64" fn compute_ldprt_coeffs(
    this: EngineObj,
    data_in: *mut c_void,
    sh_order: u32,
    norm_out: *mut D3DXVECTOR3,
    data_out: *mut c_void,
) -> HRESULT {
    run(|| {
        if data_in.is_null()
            || data_out.is_null()
            || !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&sh_order)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let (in_shape, in_data) = read_samples(Interface(data_in))?;
        let out_if = Interface(data_out);
        let out_shape = read_prt_shape(out_if)?;
        let coeffs = (sh_order * sh_order) as usize;
        if in_shape.coeffs as usize != coeffs
            || out_shape.samples != in_shape.samples
            || out_shape.channels != in_shape.channels
            || out_shape.coeffs != sh_order
        {
            return Err(D3DERR_INVALIDCALL);
        }
        if !norm_out.is_null() {
            checked_range(norm_out, in_shape.samples as usize, true)?;
        }
        let fallback_normals = {
            let eng = lock_engine(this)?;
            eng.normals.clone()
        };
        let n_samples = in_shape.samples as usize;
        let channels = in_shape.channels as usize;
        let in_stride = in_shape.stride();
        let out_stride = out_shape.stride();
        let mut out = vec![0.0f32; n_samples * out_stride];

        for si in 0..n_samples {
            // Compute optimal lobe direction from band-1 linear SH dipole averaged across channels.
            let mut dipole = [0.0f32; 3];
            for ch in 0..channels {
                let off = si * in_stride + ch * coeffs;
                // Real SH l=1 basis: Y_{1,-1} ~ -y, Y_{1,0} ~ z, Y_{1,1} ~ -x.
                dipole[0] -= in_data[off + 3];
                dipole[1] -= in_data[off + 1];
                dipole[2] += in_data[off + 2];
            }
            let fallback = fallback_normals
                .get(si)
                .copied()
                .unwrap_or([0.0, 0.0, 1.0]);
            let axis = normalize_or(dipole, fallback);
            if !norm_out.is_null() {
                norm_out.add(si).write_unaligned(D3DXVECTOR3 {
                    x: axis[0],
                    y: axis[1],
                    z: axis[2],
                });
            }
            let y = eval_sh(sh_order, axis);
            for ch in 0..channels {
                let in_off = si * in_stride + ch * coeffs;
                let out_off = si * out_stride + ch * sh_order as usize;
                for l in 0..sh_order as usize {
                    let start = l * l;
                    let end = (l + 1) * (l + 1);
                    let mut num = 0.0f32;
                    let mut den = 0.0f32;
                    for k in start..end {
                        num += in_data[in_off + k] * y[k];
                        den += y[k] * y[k];
                    }
                    // Zonal harmonic coefficient g_l satisfying c_{lm} ≈ g_l * Y_{lm}(axis) * sqrt(4π/(2l+1)).
                    let band_norm = ((2 * l + 1) as f32 / (4.0 * PI)).sqrt();
                    out[out_off + l] = if den > 1e-12 { (num / den) * band_norm } else { 0.0 };
                }
            }
        }
        write_prt_samples(out_if, out_shape, &out)
    })
}

unsafe extern "win64" fn scale_mesh_chunk(
    this: EngineObj,
    mesh_chunk: u32,
    scale: f32,
    data_out: *mut c_void,
) -> HRESULT {
    run(|| {
        if !scale.is_finite() || data_out.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let out_if = Interface(data_out);
        let (shape, mut data) = read_samples(out_if)?;
        let (nv, mask) = {
            let eng = lock_engine(this)?;
            let nv = eng.positions.len();
            let mut mask = vec![false; nv];
            for (fi, &[i0, i1, i2]) in eng.geometry.faces.iter().enumerate() {
                if eng.geometry.attributes[fi] == mesh_chunk {
                    mask[i0 as usize] = true;
                    mask[i1 as usize] = true;
                    mask[i2 as usize] = true;
                }
            }
            (nv, mask)
        };
        if shape.is_texture() || shape.samples as usize != nv {
            return Err(D3DERR_INVALIDCALL);
        }
        let stride = shape.stride();
        for (vi, &in_chunk) in mask.iter().enumerate() {
            if in_chunk {
                for v in &mut data[vi * stride..(vi + 1) * stride] {
                    *v *= scale;
                }
            }
        }
        write_prt_samples(out_if, shape, &data)
    })
}
crate::win64_bridge!(fn scale_mesh_chunk(EngineObj, u32, f32, *mut c_void) -> HRESULT);

unsafe extern "win64" fn multiply_albedo(this: EngineObj, data_out: *mut c_void) -> HRESULT {
    run(|| {
        if data_out.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let out_if = Interface(data_out);
        let (shape, mut data) = read_samples(out_if)?;
        let albedos = {
            let eng = lock_engine(this)?;
            if !shape.is_texture() {
                if shape.samples as usize != eng.vertex_albedo.len() {
                    return Err(D3DERR_INVALIDCALL);
                }
                eng.vertex_albedo.clone()
            } else {
                let Some(ref tm) = eng.texels else {
                    return Err(D3DERR_INVALIDCALL);
                };
                if (tm.width, tm.height) != (shape.width, shape.height) {
                    return Err(D3DERR_INVALIDCALL);
                }
                tm.albedo.clone()
            }
        };
        let coeffs = shape.coeffs as usize;
        let channels = shape.channels as usize;
        let stride = shape.stride();
        for (si, alb) in albedos.iter().enumerate() {
            let base = si * stride;
            for ch in 0..channels {
                let a = alb[ch];
                for k in 0..coeffs {
                    data[base + ch * coeffs + k] *= a;
                }
            }
        }
        write_prt_samples(out_if, shape, &data)
    })
}

unsafe extern "win64" fn set_callback(
    this: EngineObj,
    cb: *const c_void,
    frequency: f32,
    user_context: *mut c_void,
) -> HRESULT {
    run(|| {
        if !frequency.is_finite() || frequency < 0.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut eng = lock_engine(this)?;
        if cb.is_null() {
            eng.callback = None;
            return Ok(());
        }
        let callback = Callback {
            address: cb as usize,
            context: user_context,
        };
        callback.check()?;
        eng.callback = Some((callback, frequency));
        Ok(())
    })
}
crate::win64_bridge!(fn set_callback(EngineObj, *const c_void, f32, *mut c_void) -> HRESULT);

unsafe extern "win64" fn shadow_ray_intersects(
    this: EngineObj,
    ray_pos: *const D3DXVECTOR3,
    ray_dir: *const D3DXVECTOR3,
) -> BOOL {
    if ray_pos.is_null()
        || ray_dir.is_null()
        || checked_range(ray_pos, 1, false).is_err()
        || checked_range(ray_dir, 1, false).is_err()
    {
        return 0;
    }
    let p = ray_pos.read_unaligned();
    let d = ray_dir.read_unaligned();
    let orig = [p.x, p.y, p.z];
    let raw_dir = [d.x, d.y, d.z];
    if !finite3(orig) || !finite3(raw_dir) {
        return 0;
    }
    let l = len3(raw_dir);
    if l <= 1e-12 {
        return 0;
    }
    let dir = [raw_dir[0] / l, raw_dir[1] / l, raw_dir[2] / l];
    let Ok(eng) = lock_engine(this) else {
        return 0;
    };
    let hit = any_hit_triangles(
        &eng.positions,
        &eng.geometry.faces,
        orig,
        dir,
        eng.min_t,
        eng.max_t,
    ) || eng.blocker.as_ref().is_some_and(|(bp, bf)| {
        any_hit_triangles(bp, bf, orig, dir, eng.min_t, eng.max_t)
    });
    BOOL::from(hit)
}

unsafe extern "win64" fn closest_ray_intersects(
    this: EngineObj,
    ray_pos: *const D3DXVECTOR3,
    ray_dir: *const D3DXVECTOR3,
    face_index: *mut u32,
    u_out: *mut f32,
    v_out: *mut f32,
    dist_out: *mut f32,
) -> BOOL {
    if ray_pos.is_null()
        || ray_dir.is_null()
        || checked_range(ray_pos, 1, false).is_err()
        || checked_range(ray_dir, 1, false).is_err()
    {
        return 0;
    }
    if (!face_index.is_null() && checked_range(face_index, 1, true).is_err())
        || (!u_out.is_null() && checked_range(u_out, 1, true).is_err())
        || (!v_out.is_null() && checked_range(v_out, 1, true).is_err())
        || (!dist_out.is_null() && checked_range(dist_out, 1, true).is_err())
    {
        return 0;
    }
    let p = ray_pos.read_unaligned();
    let d = ray_dir.read_unaligned();
    let orig = [p.x, p.y, p.z];
    let raw_dir = [d.x, d.y, d.z];
    if !finite3(orig) || !finite3(raw_dir) {
        return 0;
    }
    let l = len3(raw_dir);
    if l <= 1e-12 {
        return 0;
    }
    let dir = [raw_dir[0] / l, raw_dir[1] / l, raw_dir[2] / l];
    let Ok(eng) = lock_engine(this) else {
        return 0;
    };
    let Some((fi, u, v, t)) = closest_hit_triangles(
        &eng.positions,
        &eng.geometry.faces,
        orig,
        dir,
        eng.min_t,
        eng.max_t,
    ) else {
        return 0;
    };
    if !face_index.is_null() {
        face_index.write_unaligned(fi);
    }
    if !u_out.is_null() {
        u_out.write_unaligned(u);
    }
    if !v_out.is_null() {
        v_out.write_unaligned(v);
    }
    if !dist_out.is_null() {
        dist_out.write_unaligned(t);
    }
    1
}

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 35]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID_PRT_ENGINE, "ID3DXPRTEngine");
        [
            query_engine as *const () as usize,
            com_add_ref::<State> as *const () as usize,
            com_release::<State> as *const () as usize,
            crate::bridge_entry!(set_mesh_materials) as usize,
            set_per_vertex_albedo as *const () as usize,
            set_per_texel_albedo as *const () as usize,
            get_vertex_albedo as *const () as usize,
            set_per_texel_normals as *const () as usize,
            extract_per_vertex_albedo as *const () as usize,
            resample_buffer as *const () as usize,
            get_adapted_mesh as *const () as usize,
            get_num_verts as *const () as usize,
            get_num_faces as *const () as usize,
            crate::bridge_entry!(set_min_max_intersection) as usize,
            crate::bridge_entry!(robust_mesh_refine) as usize,
            crate::bridge_entry!(set_sampling_info) as usize,
            compute_direct_lighting_sh as *const () as usize,
            crate::bridge_entry!(compute_direct_lighting_sh_adaptive) as usize,
            crate::bridge_entry!(compute_direct_lighting_sh_gpu) as usize,
            compute_ss as *const () as usize,
            crate::bridge_entry!(compute_ss_adaptive) as usize,
            compute_bounce as *const () as usize,
            crate::bridge_entry!(compute_bounce_adaptive) as usize,
            compute_volume_samples_direct_sh as *const () as usize,
            compute_volume_samples as *const () as usize,
            compute_surf_samples_direct_sh as *const () as usize,
            compute_surf_samples_bounce as *const () as usize,
            free_ss_data as *const () as usize,
            free_bounce_data as *const () as usize,
            compute_ldprt_coeffs as *const () as usize,
            crate::bridge_entry!(scale_mesh_chunk) as usize,
            multiply_albedo as *const () as usize,
            crate::bridge_entry!(set_callback) as usize,
            shadow_ray_intersects as *const () as usize,
            closest_ray_intersects as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn D3DXCreatePRTEngine(
    mesh: *mut c_void,
    adjacency: *mut u32,
    extract_uv: BOOL,
    blocker_mesh: *mut c_void,
    out_engine: *mut *mut c_void,
) -> HRESULT {
    run(|| {
        if out_engine.is_null() || checked_range(out_engine, 1, true).is_err() {
            return Err(D3DERR_INVALIDCALL);
        }
        write_null_out(out_engine);
        if mesh.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let geometry = Geometry::read(Mesh(mesh))?;
        let nf = geometry.faces.len();
        if !adjacency.is_null() {
            checked_range(adjacency, nf * 3, false)?;
        }
        let (positions, normals) = extract_mesh_arrays(&geometry, extract_uv != 0)?;
        let blocker = if !blocker_mesh.is_null() {
            let bg = Geometry::read_base(Mesh(blocker_mesh))?;
            let (bp, _) = extract_mesh_arrays(&bg, false)?;
            Some((bp, bg.faces))
        } else {
            None
        };
        let nv = positions.len();
        let face_remap: Vec<u32> = (0..nf as u32).collect();
        let vert_remap: Vec<[u32; 3]> = (0..nv as u32).map(|i| [i, 0, 0]).collect();
        let vert_weights: Vec<[f32; 3]> = vec![[1.0, 0.0, 0.0]; nv];
        let engine = Engine {
            geometry,
            positions,
            normals,
            blocker,
            materials: Vec::new(),
            length_scale: 1.0,
            vertex_albedo: vec![[1.0, 1.0, 1.0, 1.0]; nv],
            texels: None,
            face_remap,
            vert_remap,
            vert_weights,
            min_t: DEFAULT_MIN_T,
            max_t: DEFAULT_MAX_T,
            num_rays: DEFAULT_RAYS,
            use_sphere: false,
            use_cosine: true,
            adaptive: false,
            adaptive_thresh: 0.005,
            callback: None,
            bounce_cached: false,
            ss_cached: false,
        };
        let obj = ComObj::new(vtable(), Mutex::new(engine));
        out_engine.write_unaligned(obj.cast());
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::d3dx9_43::mesh_object::tests::TestDevice;
    use crate::misc::d3dx9_43::mesh_object::D3DXCreateMeshFVF;
    use crate::com::{com_call_qi, com_call_release};

    // Minimal D3DFVF_XYZ | D3DFVF_NORMAL mesh (24 bytes/vertex).
    const FVF_XYZ_NORMAL: u32 = 0x002 | 0x010;

    unsafe fn make_quad_mesh(dev: &mut TestDevice, z: f32, normal_z: f32, size: f32) -> *mut c_void {
        let mut mesh = null_mut();
        assert_eq!(
            D3DXCreateMeshFVF(2, 4, 0, FVF_XYZ_NORMAL, dev.ptr(), &mut mesh),
            S_OK
        );
        let m = Mesh(mesh);
        let verts: [[f32; 6]; 4] = [
            [-size, -size, z, 0.0, 0.0, normal_z],
            [size, -size, z, 0.0, 0.0, normal_z],
            [size, size, z, 0.0, 0.0, normal_z],
            [-size, size, z, 0.0, 0.0, normal_z],
        ];
        m.with_buffer(crate::misc::d3dx9_43::mesh_cpu::BASE_LOCK_VERTEX, 0, |p| {
            std::ptr::copy_nonoverlapping(
                verts.as_ptr().cast::<u8>(),
                p,
                std::mem::size_of_val(&verts),
            );
            Ok(())
        })
        .unwrap();
        let idx: [u16; 6] = [0, 1, 2, 0, 2, 3];
        m.with_buffer(crate::misc::d3dx9_43::mesh_cpu::BASE_LOCK_INDEX, 0, |p| {
            std::ptr::copy_nonoverlapping(
                idx.as_ptr().cast::<u8>(),
                p,
                std::mem::size_of_val(&idx),
            );
            Ok(())
        })
        .unwrap();
        mesh
    }

    #[test]
    fn prt_engine_direct_sh_ray_queries_albedo_ldprt_and_refinement() {
        unsafe {
            let mut dev = TestDevice::new();
            let mut out = null_mut();
            assert_eq!(
                D3DXCreatePRTEngine(null_mut(), null_mut(), 0, null_mut(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXCreatePRTEngine(null_mut(), null_mut(), 0, null_mut(), null_mut()),
                D3DERR_INVALIDCALL
            );

            let quad = make_quad_mesh(&mut dev, 0.0, 1.0, 1.0);
            let blocker = make_quad_mesh(&mut dev, 2.0, -1.0, 10.0);
            let mut eng_raw = null_mut();
            assert_eq!(
                D3DXCreatePRTEngine(quad, null_mut(), 0, null_mut(), &mut eng_raw),
                S_OK
            );
            assert!(!eng_raw.is_null());

            // QI check
            let mut qi = null_mut();
            assert_eq!(com_call_qi(eng_raw, &IID_PRT_ENGINE, &mut qi), S_OK);
            assert_eq!(qi, eng_raw);
            com_call_release(qi);

            let eng = eng_raw.cast::<ComObj<State>>();
            assert_eq!(get_num_verts(eng), 4);
            assert_eq!(get_num_faces(eng), 2);

            // Ray hit tests
            let pos = D3DXVECTOR3 { x: 0.0, y: 0.0, z: 5.0 };
            let dir_hit = D3DXVECTOR3 { x: 0.0, y: 0.0, z: -1.0 };
            let dir_miss = D3DXVECTOR3 { x: 0.0, y: 0.0, z: 1.0 };
            assert_eq!(shadow_ray_intersects(eng, &pos, &dir_hit), 1);
            assert_eq!(shadow_ray_intersects(eng, &pos, &dir_miss), 0);

            let mut fi = u32::MAX;
            let mut dist = 0.0f32;
            assert_eq!(
                closest_ray_intersects(eng, &pos, &dir_hit, &mut fi, null_mut(), null_mut(), &mut dist),
                1
            );
            assert!(fi < 2);
            assert!((dist - 5.0).abs() < 1e-4);

            // Direct SH on unoccluded plane: Y_00 transfer ≈ 1/(2*sqrt(PI)) ≈ 0.282095.
            assert_eq!(set_sampling_info(eng, 256, 0, 1, 0, 0.005), S_OK);
            let mut buf_unocc = null_mut();
            assert_eq!(create_buffer(4, 9, 3, &mut buf_unocc), S_OK);
            assert_eq!(compute_direct_lighting_sh(eng, 3, buf_unocc), S_OK);
            let (_, unocc_vals) = read_samples(Interface(buf_unocc)).unwrap();
            let expected_y00 = 1.0 / (2.0 * PI.sqrt());
            assert!((unocc_vals[0] - expected_y00).abs() < 0.03);

            // Volume & surface sample direct SH
            let mut surf_buf = null_mut();
            assert_eq!(create_buffer(1, 9, 1, &mut surf_buf), S_OK);
            let sp = D3DXVECTOR3 { x: 0.0, y: 0.0, z: 0.0 };
            let sn = D3DXVECTOR3 { x: 0.0, y: 0.0, z: 1.0 };
            assert_eq!(compute_surf_samples_direct_sh(eng, 3, 1, &sp, &sn, surf_buf), S_OK);
            let (_, sv) = read_samples(Interface(surf_buf)).unwrap();
            assert!((sv[0] - expected_y00).abs() < 0.03);

            let mut vol_buf = null_mut();
            assert_eq!(create_buffer(1, 16, 1, &mut vol_buf), S_OK);
            let vp = D3DXVECTOR3 { x: 0.0, y: 0.0, z: 10.0 };
            assert_eq!(compute_volume_samples_direct_sh(eng, 2, 2, 1, &vp, vol_buf), S_OK);
            let (_, vv) = read_samples(Interface(vol_buf)).unwrap();
            assert!(vv[0] > 0.5);

            // LDPRT fitting produces 3 zonal coeffs per channel and +Z lobe normal.
            let mut ldprt_buf = null_mut();
            assert_eq!(create_buffer(4, 3, 3, &mut ldprt_buf), S_OK);
            let mut lobe_norms = [D3DXVECTOR3::default(); 4];
            assert_eq!(
                compute_ldprt_coeffs(eng, buf_unocc, 3, lobe_norms.as_mut_ptr(), ldprt_buf),
                S_OK
            );
            assert!(lobe_norms[0].z > 0.9);

            // Albedo set/get + MultiplyAlbedo + ScaleMeshChunk
            let albedos: [[f32; 3]; 4] = [[0.5, 0.25, 0.75]; 4];
            assert_eq!(set_per_vertex_albedo(eng, albedos.as_ptr().cast(), 3, 12), S_OK);
            let mut got = [D3DXCOLOR::default(); 4];
            assert_eq!(get_vertex_albedo(eng, got.as_mut_ptr(), 4), S_OK);
            assert_eq!((got[0].r, got[0].g, got[0].b), (0.5, 0.25, 0.75));
            assert_eq!(multiply_albedo(eng, buf_unocc), S_OK);
            let (_, scaled_vals) = read_samples(Interface(buf_unocc)).unwrap();
            assert!((scaled_vals[0] - unocc_vals[0] * 0.5).abs() < 1e-4);
            assert_eq!(scale_mesh_chunk(eng, 0, 2.0, buf_unocc), S_OK);
            let (_, chunk_vals) = read_samples(Interface(buf_unocc)).unwrap();
            assert!((chunk_vals[0] - unocc_vals[0]).abs() < 1e-4);

            // Subsurface scattering requires a subsurface material, then diffuses transfer.
            let mut ss_out = null_mut();
            assert_eq!(create_buffer(4, 9, 3, &mut ss_out), S_OK);
            assert_eq!(compute_ss(eng, buf_unocc, ss_out, null_mut()), D3DERR_INVALIDCALL);
            let mat = ShMaterial {
                diffuse: [0.8, 0.8, 0.8, 1.0],
                mirror: 0,
                subsurf: 1,
                relative_ior: 1.3,
                absorption: [0.05, 0.05, 0.05, 1.0],
                reduced_scattering: [1.5, 1.5, 1.5, 1.0],
            };
            let mat_ptr: *const ShMaterial = &mat;
            assert_eq!(set_mesh_materials(eng, &mat_ptr, 1, 3, 0, 1.0), S_OK);
            assert_eq!(compute_ss(eng, buf_unocc, ss_out, null_mut()), S_OK);
            let (_, ss_vals) = read_samples(Interface(ss_out)).unwrap();
            assert!(ss_vals[0] > 0.0 && ss_vals[0].is_finite());

            // Occluded engine with large overhead blocker reduces DC transfer significantly.
            let mut eng_occ_raw = null_mut();
            assert_eq!(
                D3DXCreatePRTEngine(quad, null_mut(), 0, blocker, &mut eng_occ_raw),
                S_OK
            );
            let eng_occ = eng_occ_raw.cast::<ComObj<State>>();
            assert_eq!(set_sampling_info(eng_occ, 256, 0, 1, 0, 0.005), S_OK);
            let mut buf_occ = null_mut();
            assert_eq!(create_buffer(4, 9, 3, &mut buf_occ), S_OK);
            assert_eq!(compute_direct_lighting_sh(eng_occ, 3, buf_occ), S_OK);
            let (_, occ_vals) = read_samples(Interface(buf_occ)).unwrap();
            assert!(occ_vals[0] < unocc_vals[0] * 0.25);

            // Mesh refinement + GetAdaptedMesh
            assert_eq!(robust_mesh_refine(eng, 1.0, 1), S_OK);
            assert!(get_num_faces(eng) > 2);
            assert!(get_num_verts(eng) > 4);
            let mut adapted = null_mut();
            assert_eq!(
                get_adapted_mesh(eng, dev.ptr(), null_mut(), null_mut(), null_mut(), &mut adapted),
                S_OK
            );
            assert!(!adapted.is_null());

            // Cleanup
            com_call_release(adapted);
            com_call_release(ss_out);
            com_call_release(surf_buf);
            com_call_release(vol_buf);
            com_call_release(buf_unocc);
            com_call_release(buf_occ);
            com_call_release(ldprt_buf);
            com_call_release(eng_occ_raw);
            com_call_release(eng_raw);
            com_call_release(blocker);
            com_call_release(quad);
        }
    }

    #[test]
    fn shared_sdk_d3dx9_versions_export_create_prt_engine() {
        for sdk in 24..=43 {
            let dll = format!("d3dx9_{sdk}.dll");
            let ptr = crate::lookup(&dll, "D3DXCreatePRTEngine");
            assert!(ptr.is_some(), "{dll} missing D3DXCreatePRTEngine");
            assert!(
                !crate::is_wine_stub(ptr.unwrap()),
                "{dll}!D3DXCreatePRTEngine still points to Wine stub"
            );
        }
    }
}
