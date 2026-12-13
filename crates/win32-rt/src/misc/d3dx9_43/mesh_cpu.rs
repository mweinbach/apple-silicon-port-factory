// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{mesh.c,tests/mesh.c} and
// include/d3dx9mesh.h. Copyright (C) 2005 Henri Verbeet, 2006 Ivan Gyurdiev,
// 2008-2009 David Adam, 2008 Luis Busquets, 2009 Henri Verbeet for CodeWeavers,
// 2010 Tony Wasserka, 2011 Dylan Smith, 2011 Michael Mc Donnell,
// 2013 Christian Costa. See LICENSE-LGPL-2.1.
//! CPU mesh helpers. Wine's optimizers only handle simple remaps. The cache
//! walk below uses the actual triangle list, with descending face numbers as
//! the tie break to match the ordering in the Wine conformance tests.

use super::checked_method;
use super::math;
use super::mesh::{END, TYPE_SIZE};
use super::{BOOL, D3DERR_INVALIDCALL, D3DVERTEXELEMENT9 as Element, D3DXVECTOR3, HRESULT, S_OK};
use crate::kernel32::memory::inaccessible;
use crate::types::E_OUTOFMEMORY;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;

const UNUSED: u32 = u32::MAX;
const MAX_DECL: usize = 64;

fn check<T>(address: *const T, count: usize, write: bool) -> Result<(), HRESULT> {
    let bytes = count
        .checked_mul(size_of::<T>())
        .ok_or(D3DERR_INVALIDCALL)?;
    if address.is_null() || inaccessible(address as usize, bytes, write).is_some() {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(())
}

pub(super) fn reserve<T>(count: usize) -> Result<Vec<T>, HRESULT> {
    let mut data = Vec::new();
    data.try_reserve_exact(count).map_err(|_| E_OUTOFMEMORY)?;
    Ok(data)
}

pub(super) unsafe fn read_triangles(
    indices: *const c_void,
    faces: u32,
    vertices: u32,
    wide: bool,
) -> Result<Vec<[u32; 3]>, HRESULT> {
    if vertices == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    let data = read_index_buffer(indices, faces, wide)?;
    if data.iter().flatten().any(|&i| i >= vertices) {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(data)
}

pub(super) unsafe fn read_index_buffer(
    indices: *const c_void,
    faces: u32,
    wide: bool,
) -> Result<Vec<[u32; 3]>, HRESULT> {
    if faces == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    let count = faces as usize;
    if wide {
        check(indices.cast::<[u32; 3]>(), count, false)?;
    } else {
        check(indices.cast::<[u16; 3]>(), count, false)?;
    }
    let mut result = reserve(count)?;
    for i in 0..count {
        let triangle = if wide {
            indices.cast::<[u32; 3]>().add(i).read_unaligned()
        } else {
            indices
                .cast::<[u16; 3]>()
                .add(i)
                .read_unaligned()
                .map(u32::from)
        };
        result.push(triangle);
    }
    Ok(result)
}

// D3DX remaps are indexed by the new location and contain the source location.
// See Microsoft DirectXMesh Wiki, OptimizeVertices and OptimizeFaces.
pub(super) unsafe fn optimize_vertices(
    indices: *const c_void,
    faces: u32,
    vertices: u32,
    wide: BOOL,
    out: *mut u32,
) -> HRESULT {
    let count = vertices as usize;
    if (wide == 0 && count > u16::MAX as usize) || check(out, count, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    let triangles = match read_triangles(indices, faces, vertices, wide != 0) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    let Ok(mut seen) = reserve(count) else {
        return E_OUTOFMEMORY;
    };
    seen.resize(count, false);
    let mut next = 0;
    for index in triangles.into_iter().flatten() {
        if !seen[index as usize] {
            seen[index as usize] = true;
            out.add(next).write_unaligned(index);
            next += 1;
        }
    }
    for i in next..count {
        out.add(i).write_unaligned(UNUSED);
    }
    S_OK
}

// A small post-transform LRU cache. Count misses on the original sequence as
// well so the heuristic cannot make that metric worse on already sorted data.
// Microsoft DirectXMesh OptimizeFaces documents the original D3DX9
// device-independent vertex cache size as 12.
const CACHE_SIZE: usize = 12;

fn touch(cache: &mut [u32; CACHE_SIZE], face: [u32; 3]) -> usize {
    let mut misses = 0;
    for vertex in face {
        let slot = cache.iter().position(|&v| v == vertex).unwrap_or_else(|| {
            misses += 1;
            CACHE_SIZE - 1
        });
        cache.copy_within(..slot, 1);
        cache[0] = vertex;
    }
    misses
}

pub(super) fn face_order(triangles: &[[u32; 3]], vertices: u32) -> Result<Vec<u32>, HRESULT> {
    let count = triangles.len();
    let mut order = reserve(count)?;
    let mut visited = reserve(count)?;
    visited.resize(count, false);
    // Link the incidences for each vertex in descending face order. Only
    // allocate heads for referenced vertices, even for sparse 32-bit inputs.
    let mut heads = HashMap::new();
    heads
        .try_reserve((vertices as usize).min(count * 3))
        .map_err(|_| E_OUTOFMEMORY)?;
    let mut previous = reserve(count * 3)?;
    for &vertex in triangles.iter().flatten() {
        previous.push(heads.insert(vertex, previous.len()).unwrap_or(usize::MAX));
    }

    let mut original = [UNUSED; CACHE_SIZE];
    let mut cache = original;
    let (mut old_misses, mut new_misses) = (0, 0);
    let mut restart = count;
    for &input in triangles {
        old_misses += touch(&mut original, input);
        // Inspect one pending face per cached vertex. Popping an already
        // visited incidence costs O(1) once, including on high-valence fans.
        let mut best = None;
        for &vertex in &cache {
            if vertex == UNUSED {
                break;
            }
            let Some(head) = heads.get_mut(&vertex) else {
                continue;
            };
            while *head != usize::MAX && visited[*head / 3] {
                *head = previous[*head];
            }
            if *head != usize::MAX {
                let face = *head / 3;
                let hits = triangles[face].iter().filter(|v| cache.contains(v)).count();
                best = best.max(Some((hits, face)));
            }
        }
        while restart > 0 && visited[restart - 1] {
            restart -= 1;
        }
        let face = best.map_or(restart - 1, |(_, face)| face);
        new_misses += touch(&mut cache, triangles[face]);
        visited[face] = true;
        order.push(face as u32);
    }
    if old_misses < new_misses {
        for (i, face) in order.iter_mut().enumerate() {
            *face = i as u32;
        }
    }
    Ok(order)
}

pub(super) unsafe fn optimize_faces(
    indices: *const c_void,
    faces: u32,
    vertices: u32,
    wide: BOOL,
    out: *mut u32,
) -> HRESULT {
    if (wide == 0 && faces > u16::MAX as u32) || check(out, faces as usize, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    let order = read_triangles(indices, faces, vertices, wide != 0)
        .and_then(|data| face_order(&data, vertices));
    match order {
        Ok(data) => {
            for (i, face) in data.into_iter().enumerate() {
                out.add(i).write_unaligned(face);
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

// D3DDECLMETHOD (Microsoft Learn) defines the input and output types of
// each tessellator operation. D3DX meshes pack the results into stream zero.
fn output_type(e: Element) -> Option<u8> {
    if e.stream != 0 || e.usage > 13 || e.usage_index > 15 {
        return None;
    }
    match (e.method, e.elem_type) {
        (0, ty @ 0..=16) => Some(ty),                         // DEFAULT
        (1..=3, 2..=5 | 7) => Some(2),                        // PARTIALU, PARTIALV, CROSSUV
        (4, 17) if e.offset == 0 => Some(1),                  // UV
        (5, 1..=3) => Some(0),                                // LOOKUP
        (6, 17) if e.offset == 0 && e.usage == 13 => Some(0), // LOOKUPPRESAMPLED
        _ => None,
    }
}

pub(super) unsafe fn generate_output_decl(out: *mut Element, input: *const Element) -> HRESULT {
    if out.is_null() || input.is_null() {
        return D3DERR_INVALIDCALL;
    }
    // Stage the declaration so aliased buffers work and failures cannot
    // leave a partial declaration without its end marker.
    let mut result = [END; MAX_DECL + 1];
    let mut offset = 0;
    for i in 0..=MAX_DECL {
        let src = input.wrapping_add(i);
        if check(src, 1, false).is_err() {
            return D3DERR_INVALIDCALL;
        }
        let e = src.read_unaligned();
        if e.stream == 0xff {
            if check(out, i + 1, true).is_err() {
                return D3DERR_INVALIDCALL;
            }
            for (j, &element) in result[..=i].iter().enumerate() {
                out.add(j).write_unaligned(element);
            }
            return S_OK;
        }
        let Some(elem_type) = output_type(e) else {
            return D3DERR_INVALIDCALL;
        };
        result[i] = Element {
            offset,
            elem_type,
            method: 0,
            ..e
        };
        offset += TYPE_SIZE[elem_type as usize];
    }
    D3DERR_INVALIDCALL
}

// A regular triangular grid has rows of 1..=n+1 vertices. A rectangular
// grid has (u+1)*(v+1) vertices and two faces per cell. Transition edges
// need a tessellator's connectivity rules before they can be sized safely.
unsafe fn patch_size<const N: usize>(
    api: &'static str,
    segments: *const f32,
    triangles: *mut u32,
    vertices: *mut u32,
) -> HRESULT {
    if check(segments, N, false).is_err()
        || check(triangles, 1, true).is_err()
        || check(vertices, 1, true).is_err()
    {
        return D3DERR_INVALIDCALL;
    }
    let edges = segments.cast::<[f32; N]>().read_unaligned();
    if edges.iter().any(|v| !v.is_finite()) {
        crate::report_boundary_nan(
            api,
            segments as usize,
            size_of::<[f32; N]>(),
            "non-finite segment count",
        );
        return D3DERR_INVALIDCALL;
    }
    if edges.iter().any(|&v| v < 1.0 || v >= u32::MAX as f32) {
        return D3DERR_INVALIDCALL;
    }
    // Keep both products wide through the division, including for n=65535.
    let integral = edges.iter().all(|v| v.fract() == 0.0);
    let (faces, points) = match edges.map(|v| v as u128).as_slice() {
        &[u, v, w] if integral && u == v && v == w => (u * u, (u + 1) * (u + 2) / 2),
        &[u, v, other_u, other_v] if integral && u == other_u && v == other_v => {
            (2 * u * v, (u + 1) * (v + 1))
        }
        _ => {
            log::warn!(
                "{api} cannot size a patch with fractional or mismatched edge counts {edges:?}"
            );
            return D3DERR_INVALIDCALL;
        }
    };
    let (Ok(faces), Ok(points)) = (u32::try_from(faces), u32::try_from(points)) else {
        return D3DERR_INVALIDCALL;
    };
    triangles.write_unaligned(faces);
    vertices.write_unaligned(points);
    S_OK
}

pub(super) unsafe fn rect_patch_size(
    segments: *const f32,
    triangles: *mut u32,
    vertices: *mut u32,
) -> HRESULT {
    patch_size::<4>("D3DXRectPatchSize", segments, triangles, vertices)
}

pub(super) unsafe fn tri_patch_size(
    segments: *const f32,
    triangles: *mut u32,
    vertices: *mut u32,
) -> HRESULT {
    patch_size::<3>("D3DXTriPatchSize", segments, triangles, vertices)
}

// ID3DXBaseMesh and ID3DXPatchMesh have distinct slot layouts in d3dx9mesh.h.
// The COM object may belong to the guest. Never treat it as a host mesh.
pub(super) const BASE_LOCK_VERTEX: usize = 15;
pub(super) const BASE_LOCK_INDEX: usize = 17;
const PATCH_LOCK_VERTEX: usize = 12;
const READONLY: u32 = 0x10;

#[derive(Clone, Copy)]
pub(super) struct Mesh(pub(super) *mut c_void);

fn succeeded(hr: HRESULT) -> Result<(), HRESULT> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

impl Mesh {
    pub(super) unsafe fn get(self, slot: usize) -> Result<u32, HRESULT> {
        Ok(crate::call_guest8(
            checked_method(self.0, slot)?,
            self.0 as u64,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as u32)
    }

    pub(super) unsafe fn request(self, slot: usize, a: u64, b: u64) -> Result<(), HRESULT> {
        succeeded(crate::call_guest8(
            checked_method(self.0, slot)?,
            self.0 as u64,
            a,
            b,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT)
    }

    pub(super) unsafe fn with_buffer<T>(
        self,
        slot: usize,
        flags: u32,
        use_buffer: impl FnOnce(*mut u8) -> Result<T, HRESULT>,
    ) -> Result<T, HRESULT> {
        // Check both slots before acquiring the buffer. Pair every successful
        // Lock with Unlock, including null data and nested callback failures.
        let unlock = checked_method(self.0, slot + 1)?;
        let mut data = std::ptr::null_mut::<u8>();
        self.request(slot, flags as u64, std::ptr::addr_of_mut!(data) as u64)?;
        let result = if data.is_null() {
            Err(D3DERR_INVALIDCALL)
        } else {
            use_buffer(data)
        };
        let hr = crate::call_guest8(unlock, self.0 as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
        let value = result?;
        succeeded(hr)?;
        Ok(value)
    }

    pub(super) unsafe fn declaration(
        self,
        patch: bool,
    ) -> Result<[Element; MAX_DECL + 1], HRESULT> {
        let mut declaration = [Element::default(); MAX_DECL + 1];
        self.request(
            if patch { 5 } else { 7 },
            declaration.as_mut_ptr() as u64,
            0,
        )?;
        let end = declaration
            .iter()
            .position(|e| e.stream == 0xff)
            .ok_or(D3DERR_INVALIDCALL)?;
        // Never expose attributes supplied after the first terminator.
        declaration[end..].fill(END);
        Ok(declaration)
    }

    unsafe fn layout(self, patch: bool) -> Result<VertexLayout, HRESULT> {
        let declaration = self.declaration(patch)?;
        let attribute = |usage| {
            declaration
                .iter()
                .copied()
                .find(|e| e.stream == 0 && e.usage == usage && e.usage_index == 0 && e.method == 0)
        };
        let position = attribute(0)
            .filter(|e| e.elem_type <= 3)
            .ok_or(D3DERR_INVALIDCALL)?;
        let count = self.get(if patch { 4 } else { 5 })?;
        let stride = if patch {
            super::mesh::decl_stats(declaration.as_ptr(), 0).1
        } else {
            self.get(8)?
        } as usize;
        if count == 0
            || (count as usize) * stride > u32::MAX as usize
            || position.offset as usize + TYPE_SIZE[position.elem_type as usize] as usize > stride
        {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(VertexLayout {
            count,
            stride,
            position,
            normal: attribute(3),
        })
    }

    unsafe fn positions(self, patch: bool) -> Result<Vec<D3DXVECTOR3>, HRESULT> {
        let layout = self.layout(patch)?;
        let slot = if patch {
            PATCH_LOCK_VERTEX
        } else {
            BASE_LOCK_VERTEX
        };
        self.with_buffer(slot, READONLY, |data| {
            layout.check_buffer(data, false)?;
            let mut positions = reserve(layout.count as usize)?;
            for i in 0..layout.count {
                positions.push(layout.read_position(data, i)?);
            }
            Ok(positions)
        })
    }
}

struct VertexLayout {
    count: u32,
    stride: usize,
    position: Element,
    normal: Option<Element>,
}

impl VertexLayout {
    fn check_buffer(&self, data: *const u8, write: bool) -> Result<(), HRESULT> {
        let bytes = self
            .stride
            .checked_mul(self.count as usize)
            .ok_or(D3DERR_INVALIDCALL)?;
        check(data, bytes, false)?;
        if write {
            check(data, bytes, true)?;
        }
        Ok(())
    }

    // The caller checks the complete locked buffer and the vertex index.
    unsafe fn read_position(&self, data: *const u8, index: u32) -> Result<D3DXVECTOR3, HRESULT> {
        let p = data
            .add(index as usize * self.stride + self.position.offset as usize)
            .cast::<f32>();
        let mut value = D3DXVECTOR3 {
            x: p.read_unaligned(),
            y: 0.0,
            z: 0.0,
        };
        if self.position.elem_type >= 1 {
            value.y = p.add(1).read_unaligned();
        }
        if self.position.elem_type >= 2 {
            value.z = p.add(2).read_unaligned();
        }
        if !finite(value) {
            crate::report_boundary_nan(
                "D3DX mesh position",
                p as usize,
                TYPE_SIZE[self.position.elem_type as usize] as usize,
                "non-finite vertex",
            );
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(value)
    }
}

fn finite(v: D3DXVECTOR3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

pub(super) unsafe fn mesh_positions(mesh: *mut c_void) -> Result<Vec<D3DXVECTOR3>, HRESULT> {
    Mesh(mesh).positions(false)
}

pub(super) unsafe fn patch_mesh_positions(mesh: *mut c_void) -> Result<Vec<D3DXVECTOR3>, HRESULT> {
    Mesh(mesh).positions(true)
}

impl Mesh {
    /// ID3DXBaseMesh::GetAttributeTable returns D3DXATTRIBUTERANGE records
    /// containing the subset ID, first face, face count, first vertex and
    /// vertex count. A second call may shrink or invalidate the table.
    pub(super) unsafe fn attribute_table(self, faces: u32) -> Result<Vec<[u32; 5]>, HRESULT> {
        let table = self.attribute_table_or_empty(faces)?;
        if table.is_empty() {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(table)
    }

    pub(super) unsafe fn attribute_table_or_empty(
        self,
        faces: u32,
    ) -> Result<Vec<[u32; 5]>, HRESULT> {
        let mut count = 0u32;
        self.request(19, 0, std::ptr::addr_of_mut!(count) as u64)?;
        if count == 0 {
            return Ok(Vec::new());
        }
        if count > faces {
            return Err(D3DERR_INVALIDCALL);
        }
        if count as usize > super::mesh_object::MAX_BUFFER / size_of::<[u32; 5]>() {
            return Err(E_OUTOFMEMORY);
        }
        let mut table = reserve(count as usize)?;
        table.resize(count as usize, [0u32; 5]);
        self.request(
            19,
            table.as_mut_ptr() as u64,
            std::ptr::addr_of_mut!(count) as u64,
        )?;
        if count as usize > table.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        table.truncate(count as usize);
        Ok(table)
    }

    // GetAttributeTable returns D3DXATTRIBUTERANGE records. Only the first
    // matching range participates, even when the attribute occurs again.
    unsafe fn face_range(
        self,
        subset: Option<u32>,
        faces: u32,
    ) -> Result<Option<std::ops::Range<u32>>, HRESULT> {
        let Some(attribute) = subset else {
            return Ok(Some(0..faces));
        };
        let rows = self.attribute_table(faces)?;
        Ok(rows.iter().find(|row| row[0] == attribute).map(|row| {
            let start = row[1].min(faces);
            start..start.saturating_add(row[2]).min(faces)
        }))
    }
}

#[derive(Default)]
struct Hits {
    count: u32,
    nearest: Option<(u32, f32, f32, f32)>,
    records: Vec<u8>,
}

impl Hits {
    unsafe fn test(
        &mut self,
        face: u32,
        triangle: [D3DXVECTOR3; 3],
        position: &D3DXVECTOR3,
        direction: &D3DXVECTOR3,
        collect: bool,
    ) -> Result<(), HRESULT> {
        let (mut u, mut v, mut distance) = (0.0, 0.0, 0.0);
        if super::math::intersect_tri(
            &triangle[0],
            &triangle[1],
            &triangle[2],
            position,
            direction,
            &mut u,
            &mut v,
            &mut distance,
        ) == 0
        {
            return Ok(());
        }
        if self.nearest.is_none_or(|(_, _, _, d)| distance < d) {
            self.nearest = Some((face, u, v, distance));
        }
        if collect {
            // D3DXINTERSECTINFO in face traversal order. ID3DXBuffer exposes
            // a DWORD byte count even on 64-bit Windows.
            if self.count >= u32::MAX / 16 {
                return Err(E_OUTOFMEMORY);
            }
            self.records.try_reserve(16).map_err(|_| E_OUTOFMEMORY)?;
            for word in [face, u.to_bits(), v.to_bits(), distance.to_bits()] {
                self.records.extend_from_slice(&word.to_le_bytes());
            }
        }
        self.count += 1;
        Ok(())
    }
}

unsafe fn trace_ray(
    mesh: Mesh,
    subset: Option<u32>,
    position: D3DXVECTOR3,
    direction: D3DXVECTOR3,
    collect: bool,
) -> Result<Option<Hits>, HRESULT> {
    let layout = mesh.layout(false)?;
    if layout.position.elem_type != 2 {
        return Err(D3DERR_INVALIDCALL);
    }
    let faces = mesh.get(4)?;
    let wide = mesh.get(9)? & 1 != 0;
    let Some(range) = mesh.face_range(subset, faces)? else {
        return Ok(None);
    };
    if range.is_empty() {
        return Ok(Some(Hits::default()));
    }
    mesh.with_buffer(BASE_LOCK_VERTEX, READONLY, |vertices| {
        mesh.with_buffer(BASE_LOCK_INDEX, READONLY, |indices| {
            layout.check_buffer(vertices, false)?;
            let start = range.start as usize * if wide { 12 } else { 6 };
            let triangles = read_triangles(
                indices.wrapping_add(start).cast(),
                range.end - range.start,
                layout.count,
                wide,
            )?;
            let mut hits = Hits::default();
            for (face, [a, b, c]) in range.zip(triangles) {
                let triangle = [
                    layout.read_position(vertices, a)?,
                    layout.read_position(vertices, b)?,
                    layout.read_position(vertices, c)?,
                ];
                hits.test(face, triangle, &position, &direction, collect)?;
            }
            Ok(Some(hits))
        })
    })
}

pub(super) unsafe fn intersect(
    mesh: *mut c_void,
    subset: Option<u32>,
    position: *const D3DXVECTOR3,
    direction: *const D3DXVECTOR3,
    hit: *mut BOOL,
    face: *mut u32,
    u: *mut f32,
    v: *mut f32,
    distance: *mut f32,
    all_hits: *mut *mut c_void,
    count: *mut u32,
) -> HRESULT {
    if check(position, 1, false).is_err()
        || check(direction, 1, false).is_err()
        || check(hit, 1, true).is_err()
    {
        return D3DERR_INVALIDCALL;
    }
    for source in [position, direction] {
        if !finite(source.read_unaligned()) {
            crate::report_boundary_nan(
                "D3DXIntersect",
                source as usize,
                size_of::<D3DXVECTOR3>(),
                "non-finite ray",
            );
            return D3DERR_INVALIDCALL;
        }
    }
    let hits = match trace_ray(
        Mesh(mesh),
        subset,
        position.read_unaligned(),
        direction.read_unaligned(),
        !all_hits.is_null(),
    ) {
        Ok(hits) => hits,
        Err(hr) => return hr,
    };
    // Validate outputs after the last guest callback. A missing attribute
    // leaves every optional output, even the count, untouched.
    if check(hit, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    let Some(hits) = hits else {
        hit.write_unaligned(0);
        return S_OK;
    };
    if (!all_hits.is_null() && check(all_hits, 1, true).is_err())
        || (!count.is_null() && check(count, 1, true).is_err())
    {
        return D3DERR_INVALIDCALL;
    }
    if let Some((index, nearest_u, nearest_v, nearest_distance)) = hits.nearest {
        for dst in [face, u.cast(), v.cast(), distance.cast()] {
            if !dst.is_null() && check(dst, 1, true).is_err() {
                return D3DERR_INVALIDCALL;
            }
        }
        if !face.is_null() {
            face.write_unaligned(index);
        }
        for (dst, value) in [(u, nearest_u), (v, nearest_v), (distance, nearest_distance)] {
            if !dst.is_null() {
                dst.write_unaligned(value);
            }
        }
    }
    hit.write_unaligned(i32::from(hits.count != 0));
    if !count.is_null() {
        count.write_unaligned(hits.count);
    }
    if !all_hits.is_null() {
        let buffer = if hits.records.is_empty() {
            std::ptr::null_mut()
        } else {
            super::blob::new(hits.records)
        };
        all_hits.write_unaligned(buffer);
    }
    S_OK
}

impl Mesh {
    pub(super) unsafe fn point_reps(
        self,
        adjacency: *const u32,
        faces: u32,
        vertices: u32,
    ) -> Result<Option<Vec<u32>>, HRESULT> {
        if adjacency.is_null() {
            return Ok(None);
        }
        check(adjacency.cast::<[u32; 3]>(), faces as usize, false)?;
        for i in 0..faces as usize * 3 {
            let adjacent = adjacency.add(i).read_unaligned();
            if adjacent != UNUSED && adjacent >= faces {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        let mut reps = reserve(vertices as usize)?;
        reps.resize(vertices as usize, UNUSED);
        // ID3DXBaseMesh::ConvertAdjacencyToPointReps performs the welding.
        self.request(21, adjacency as u64, reps.as_mut_ptr() as u64)?;
        if reps.iter().any(|&r| r >= vertices) {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Some(reps))
    }
}

// D3DXComputeNormals uses the default D3DXComputeTangentFrameEx weighting:
// the angle subtended at each corner, independent of triangle area.
pub(super) fn corner_angle(a: D3DXVECTOR3, b: D3DXVECTOR3) -> f32 {
    let denominator = math::vec3_len(a) * math::vec3_len(b);
    if denominator == 0.0 {
        return 0.0;
    }
    (math::vec3_dot(a, b) / denominator).clamp(-1.0, 1.0).acos()
}

unsafe fn update_normals(mesh: Mesh, adjacency: *const u32) -> Result<(), HRESULT> {
    let layout = mesh.layout(false)?;
    let normal = layout
        .normal
        .filter(|n| matches!(n.elem_type, 2 | 3))
        .ok_or(D3DERR_INVALIDCALL)?;
    let offset = normal.offset as usize;
    let end = offset + TYPE_SIZE[normal.elem_type as usize] as usize;
    let pos = layout.position.offset as usize;
    let pos_end = pos + TYPE_SIZE[layout.position.elem_type as usize] as usize;
    if end > layout.stride || (offset < pos_end && pos < end) {
        return Err(D3DERR_INVALIDCALL);
    }
    let faces = mesh.get(4)?;
    let wide = mesh.get(9)? & 1 != 0;
    let reps = mesh.point_reps(adjacency, faces, layout.count)?;
    let representative = |index: u32| reps.as_ref().map_or(index, |r| r[index as usize]) as usize;

    mesh.with_buffer(BASE_LOCK_INDEX, 0, |indices| {
        let triangles = read_triangles(indices.cast(), faces, layout.count, wide)?;
        mesh.with_buffer(BASE_LOCK_VERTEX, 0, |vertices| {
            layout.check_buffer(vertices, true)?;
            let mut sums = reserve(layout.count as usize)?;
            sums.resize(layout.count as usize, D3DXVECTOR3::default());
            for tri in triangles {
                let p = [
                    layout.read_position(vertices, tri[0])?,
                    layout.read_position(vertices, tri[1])?,
                    layout.read_position(vertices, tri[2])?,
                ];
                let cross =
                    math::vec3_cross(math::vec3_sub(p[1], p[0]), math::vec3_sub(p[2], p[0]));
                let unit = math::vec3_normalize_val(cross);
                for i in 0..3 {
                    let a = math::vec3_sub(p[(i + 1) % 3], p[i]);
                    let b = math::vec3_sub(p[(i + 2) % 3], p[i]);
                    let w = corner_angle(a, b);
                    let sum = &mut sums[representative(tri[i])];
                    sum.x += unit.x * w;
                    sum.y += unit.y * w;
                    sum.z += unit.z * w;
                }
            }
            // Normalize every representative before scattering. A seam may
            // refer to a representative with a higher vertex index.
            for sum in &mut sums {
                if !finite(*sum) {
                    return Err(D3DERR_INVALIDCALL);
                }
                *sum = math::vec3_normalize_val(*sum);
            }
            for i in 0..layout.count {
                let dst = vertices.add(i as usize * layout.stride + offset);
                dst.cast::<D3DXVECTOR3>()
                    .write_unaligned(sums[representative(i)]);
                if normal.elem_type == 3 {
                    dst.add(12).cast::<f32>().write_unaligned(1.0);
                }
            }
            Ok(())
        })
    })
}

pub(super) unsafe fn compute_normals(mesh: *mut c_void, adjacency: *const u32) -> HRESULT {
    update_normals(Mesh(mesh), adjacency).err().unwrap_or(S_OK)
}

const D3DXERR_INVALIDMESH: HRESULT = 0x8876_0b55u32 as i32; // MAKE_DDHRESULT(2901)

// Each index is a corner of a particular face. Join corresponding corners
// across reciprocal edges, including attribute seams where the two corner
// indices can differ. A vertex used by disconnected fans is a bow-tie.
pub(super) fn representative(links: &mut [u32], mut corner: usize) -> usize {
    while links[corner] as usize != corner {
        let parent = links[corner] as usize;
        links[corner] = links[parent];
        corner = links[corner] as usize;
    }
    corner
}

pub(super) fn validate_topology(
    triangles: &[[u32; 3]],
    neighbors: &[[u32; 3]],
    vertices: u32,
    unused_index: u32,
) -> Result<Option<(usize, &'static str)>, HRESULT> {
    // Microsoft D3DXValidMesh checks indices. The adjacency checks follow
    // DirectXMesh Validate and Wine's simple bow-tie conformance case.
    let corners = triangles
        .len()
        .checked_mul(3)
        .filter(|&n| n <= u32::MAX as usize)
        .ok_or(D3DERR_INVALIDCALL)?;
    let mut links = reserve(corners)?;
    links.extend(0..corners as u32);
    for (face, (&indices, &adj)) in triangles.iter().zip(neighbors).enumerate() {
        if indices == [unused_index; 3] && adj == [UNUSED; 3] {
            continue;
        }
        for edge in 0..3 {
            let a = indices[edge];
            let b = indices[(edge + 1) % 3];
            if a == unused_index || a >= vertices {
                return Ok(Some((face, "an invalid vertex index")));
            }
            if a == b {
                return Ok(Some((face, "a repeated vertex in one triangle")));
            }
            let other = adj[edge];
            if other == UNUSED {
                continue;
            }
            if other as usize >= triangles.len() || other as usize == face {
                return Ok(Some((face, "an invalid adjacent face")));
            }
            if adj[..edge].contains(&other) {
                return Ok(Some((face, "a duplicate neighbor")));
            }
            let other = other as usize;
            let Some(opposite) = neighbors[other].iter().position(|&f| f as usize == face) else {
                return Ok(Some((face, "asymmetric adjacency")));
            };
            if other < face {
                continue;
            }
            let right = triangles[other];
            if a == right[opposite] || b == right[(opposite + 1) % 3] {
                return Ok(Some((face, "inconsistent edge winding")));
            }
            for i in 0..2 {
                let source = face * 3 + (edge + i) % 3;
                let destination = other * 3 + (opposite + 1 - i) % 3;
                let first = representative(&mut links, source);
                let second = representative(&mut links, destination);
                links[second] = first as u32;
            }
        }
    }
    let mut fans = HashMap::new();
    fans.try_reserve(corners.min(vertices as usize))
        .map_err(|_| E_OUTOFMEMORY)?;
    for (corner, &vertex) in triangles.iter().flatten().enumerate() {
        if vertex == unused_index {
            continue;
        }
        let current = representative(&mut links, corner);
        if fans
            .insert(vertex, current)
            .is_some_and(|prior| prior != current)
        {
            return Ok(Some((
                corner / 3,
                "a bow-tie vertex shared by disconnected triangle fans",
            )));
        }
    }
    Ok(None)
}

unsafe fn validate_mesh(
    mesh: Mesh,
    adjacency: *const u32,
    errors: *mut *mut c_void,
) -> Result<(), HRESULT> {
    if adjacency.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    if !errors.is_null() {
        check(errors, 1, true)?;
    }
    let faces = mesh.get(4)?;
    let vertices = mesh.get(5)?;
    let wide = mesh.get(9)? & 1 != 0;
    if vertices == 0 || faces.checked_mul(if wide { 12 } else { 6 }).is_none() {
        return Err(D3DERR_INVALIDCALL);
    }
    let neighbors = read_index_buffer(adjacency.cast(), faces, true)?;
    let triangles = mesh.with_buffer(BASE_LOCK_INDEX, READONLY, |data| {
        read_index_buffer(data.cast(), faces, wide)
    })?;
    let unused_index = if wide { UNUSED } else { u16::MAX as u32 };
    let issue = validate_topology(&triangles, &neighbors, vertices, unused_index)?;
    if !errors.is_null() {
        check(errors, 1, true)?;
        let message = issue.map_or(std::ptr::null_mut(), |(face, problem)| {
            super::blob::error(&format!(
                "D3DXValidMesh found {problem} at face {face}.\r\n"
            ))
        });
        errors.write_unaligned(message);
    }
    if issue.is_some() {
        Err(D3DXERR_INVALIDMESH)
    } else {
        Ok(())
    }
}

pub(super) unsafe fn valid_mesh(
    mesh: *mut c_void,
    adjacency: *const u32,
    errors: *mut *mut c_void,
) -> HRESULT {
    validate_mesh(Mesh(mesh), adjacency, errors)
        .err()
        .unwrap_or(S_OK)
}

// Microsoft Learn D3DXValidPatchMesh checks index validity. Both
// D3DXCreatePatchMesh and ID3DXPatchMesh::LockIndexBuffer specify WORD
// indices. GetOptions is not an index-format discriminator for this mesh.
unsafe fn validate_patch(
    mesh: Mesh,
    vertices_out: *mut u32,
    patches_out: *mut u32,
    errors: *mut *mut c_void,
) -> Result<(), HRESULT> {
    let outputs = || {
        check(vertices_out, 1, true)?;
        check(patches_out, 1, true)?;
        if (vertices_out as usize).abs_diff(patches_out as usize) < size_of::<u32>() {
            return Err(D3DERR_INVALIDCALL);
        }
        if !errors.is_null() {
            check(errors, 1, true)?;
            let p = errors as usize;
            if [vertices_out, patches_out].iter().any(|&v| {
                let v = v as usize;
                v < p.saturating_add(size_of::<*mut c_void>())
                    && p < v.saturating_add(size_of::<u32>())
            }) {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        Ok(())
    };
    outputs()?;
    let patches = mesh.get(3)?;
    let vertices = mesh.get(4)?;
    let controls = mesh.get(6)?;
    // The largest documented D3DXPATCHINFO shape is a quintic rectangle.
    if vertices == 0 || patches == 0 || !(1..=36).contains(&controls) {
        return Err(D3DERR_INVALIDCALL);
    }
    let count = (patches as usize)
        .checked_mul(controls as usize)
        .filter(|&n| n <= super::mesh_object::MAX_BUFFER / size_of::<u16>())
        .ok_or(E_OUTOFMEMORY)?;
    let (bad_vertices, bad_patches, first) = mesh.with_buffer(14, READONLY, |p| {
        let p = p.cast::<u16>();
        check(p, count, false)?;
        let mut invalid = Vec::<u64>::new();
        let (mut bad_vertices, mut bad_patches) = (0u32, 0u32);
        let mut first = None;
        for patch in 0..patches {
            let before = bad_vertices;
            let base = patch as usize * controls as usize;
            for corner in 0..controls as usize {
                let vertex = p.add(base + corner).read_unaligned() as u32;
                if vertex < vertices {
                    continue;
                }
                if invalid.is_empty() {
                    // One bit per possible WORD, allocated only on errors.
                    invalid = reserve(1024)?;
                    invalid.resize(1024, 0);
                }
                let word = &mut invalid[vertex as usize / 64];
                let mask = 1u64 << (vertex % 64);
                if *word & mask != 0 {
                    // The SDK does not specify whether a repeated *invalid*
                    // control index counts once or once per occurrence.
                    log::warn!(
                        "D3DXValidPatchMesh repeated invalid control {vertex} in patch {patch}"
                    );
                    return Err(D3DERR_INVALIDCALL);
                }
                *word |= mask;
                first.get_or_insert((patch, vertex));
                bad_vertices += 1;
            }
            bad_patches += u32::from(before != bad_vertices);
        }
        Ok((bad_vertices, bad_patches, first))
    })?;
    outputs()?;
    if !errors.is_null() {
        let message = first.map_or(std::ptr::null_mut(), |(patch, vertex)| {
            super::blob::error(&format!(
                "D3DXValidPatchMesh found invalid control index {vertex} in patch {patch}.\r\n"
            ))
        });
        errors.write_unaligned(message);
    }
    vertices_out.write_unaligned(bad_vertices);
    patches_out.write_unaligned(bad_patches);
    if first.is_some() {
        Err(D3DERR_INVALIDCALL)
    } else {
        Ok(())
    }
}

pub unsafe extern "win64" fn D3DXValidPatchMesh(
    mesh: *mut c_void,
    bad_vertices: *mut u32,
    bad_patches: *mut u32,
    errors: *mut *mut c_void,
) -> HRESULT {
    validate_patch(Mesh(mesh), bad_vertices, bad_patches, errors)
        .err()
        .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn remaps_read_both_index_sizes_and_write_unaligned_dwords() {
        unsafe {
            let indices = [0u32, 1, 2, 1, 3, 2, 2, 3, 4, 3, 4, 5];
            let mut bytes = [0xccu8; 50];
            let input = bytes.as_mut_ptr().add(1);
            let mut result = [0xccu8; 26];
            let out = result.as_mut_ptr().add(1).cast::<u32>();
            for wide in [0, -1] {
                if wide == 0 {
                    input
                        .cast::<[u16; 12]>()
                        .write_unaligned(indices.map(|i| i as u16));
                } else {
                    input.cast::<[u32; 12]>().write_unaligned(indices);
                }
                assert_eq!(optimize_faces(input.cast(), 4, 6, wide, out), S_OK);
                assert_eq!(out.cast::<[u32; 4]>().read_unaligned(), [3, 2, 1, 0]);
                assert_eq!(optimize_vertices(input.cast(), 4, 6, wide, out), S_OK);
                assert_eq!(out.cast::<[u32; 6]>().read_unaligned(), [0, 1, 2, 3, 4, 5]);
            }
            let shuffled = [4u32, 1, 2, 1, 3, 2];
            assert_eq!(
                optimize_vertices(shuffled.as_ptr().cast(), 2, 6, 1, out),
                S_OK
            );
            assert_eq!(
                out.cast::<[u32; 6]>().read_unaligned(),
                [4, 1, 2, 3, UNUSED, UNUSED]
            );
            assert_eq!(
                (bytes[0], bytes[49], result[0], result[25]),
                (0xcc, 0xcc, 0xcc, 0xcc)
            );
        }
    }

    #[test]
    fn face_walk_reuses_vertices_across_interleaved_disconnected_quads() {
        let input: Vec<_> = (0..2)
            .flat_map(|side| {
                (0..20).map(move |i| {
                    let j = i * 4;
                    if side == 0 {
                        [j, j + 1, j + 2]
                    } else {
                        [j + 2, j + 1, j + 3]
                    }
                })
            })
            .collect();
        let mut order = vec![UNUSED; input.len()];
        unsafe {
            assert_eq!(
                optimize_faces(
                    input.as_ptr().cast(),
                    input.len() as u32,
                    80,
                    1,
                    order.as_mut_ptr()
                ),
                S_OK
            );
        }
        let mut cache = [UNUSED; CACHE_SIZE];
        let misses: usize = order
            .iter()
            .map(|&face| touch(&mut cache, input[face as usize]))
            .sum();
        assert_eq!(misses, 80);
        order.sort_unstable();
        assert_eq!(order, (0..40).collect::<Vec<_>>());
        // Sparse high indices, repeated indices and a disconnected face.
        assert_eq!(
            face_order(&[[0, 0, 0], [999_999, 5, 2], [1, 1, 2]], 1_000_000).unwrap(),
            [2, 1, 0]
        );
    }

    #[test]
    fn bad_indices_and_counts_leave_remaps_untouched() {
        unsafe {
            let input = [0u32, 1, 2, 3, 4, 5];
            let p = input.as_ptr().cast();
            let mut output = [0xfeedu32; 6];
            let out = output.as_mut_ptr();
            for optimize in [optimize_vertices, optimize_faces] {
                assert_eq!(optimize(null(), 1, 3, 1, out), D3DERR_INVALIDCALL);
                assert_eq!(optimize(p, 0, 3, 1, out), D3DERR_INVALIDCALL);
                assert_eq!(optimize(p, 1, 0, 1, out), D3DERR_INVALIDCALL);
                assert_eq!(optimize(p, 1, 3, 1, null_mut()), D3DERR_INVALIDCALL);
                assert_eq!(optimize(p, 2, 5, 1, out), D3DERR_INVALIDCALL);
                assert_eq!(
                    optimize((usize::MAX - 3) as *const _, 1, 3, 1, out),
                    D3DERR_INVALIDCALL
                );
            }
            assert_eq!(optimize_faces(p, 65536, 3, 0, out), D3DERR_INVALIDCALL);
            assert_eq!(output, [0xfeed; 6]);
        }
    }

    #[test]
    fn output_declaration_expands_patch_methods_and_rejects_bad_inputs() {
        let make = |ty, method, usage, usage_index| Element {
            elem_type: ty,
            method,
            usage,
            usage_index,
            ..Element::default()
        };
        let input = [
            make(3, 0, 0, 0),
            make(3, 1, 6, 0),
            make(3, 2, 7, 0),
            make(3, 3, 3, 0),
            make(17, 4, 5, 1),
            make(1, 5, 13, 0),
            make(17, 6, 13, 1),
            END,
        ];
        unsafe {
            let mut storage = [0xccu8; 66];
            let out = storage.as_mut_ptr().add(1).cast::<Element>();
            out.cast::<[Element; 8]>().write_unaligned(input);
            assert_eq!(generate_output_decl(out, out), S_OK);
            let result = out.cast::<[Element; 8]>().read_unaligned();
            assert_eq!(result.map(|e| e.elem_type), [3, 2, 2, 2, 1, 0, 0, 17]);
            assert_eq!(result.map(|e| e.offset), [0, 16, 28, 40, 52, 60, 64, 0]);
            assert!(result.iter().all(|e| e.method == 0));
            assert_eq!(
                result.map(|e| (e.usage, e.usage_index)),
                input.map(|e| (e.usage, e.usage_index))
            );
            assert_eq!((storage[0], storage[65]), (0xcc, 0xcc));
            let missing_end = [Element::default(); MAX_DECL + 1];
            assert_eq!(
                generate_output_decl(out, missing_end.as_ptr()),
                D3DERR_INVALIDCALL
            );
            for bad in [
                make(0, 1, 6, 0),
                make(1, 4, 5, 0),
                make(17, 6, 5, 0),
                make(17, 0, 0, 0),
            ] {
                assert_eq!(
                    generate_output_decl(out, [input[0], bad, END].as_ptr()),
                    D3DERR_INVALIDCALL
                );
            }
            assert_eq!(generate_output_decl(out, null()), D3DERR_INVALIDCALL);
            assert_eq!(
                generate_output_decl(null_mut(), input.as_ptr()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out.cast::<[Element; 8]>().read_unaligned(), result);
        }
    }

    #[test]
    fn patch_lattices_handle_overflow_and_unaligned_edges() {
        unsafe {
            let mut input = [0u8; 17];
            let segments = input.as_mut_ptr().add(1).cast::<f32>();
            let mut result = [0xccu8; 10];
            let f = result.as_mut_ptr().add(1).cast::<u32>();
            let v = f.add(1);
            segments
                .cast::<[f32; 4]>()
                .write_unaligned([2., 3., 2., 3.]);
            assert_eq!(rect_patch_size(segments, f, v), S_OK);
            assert_eq!((f.read_unaligned(), v.read_unaligned()), (12, 12));
            segments.cast::<[f32; 3]>().write_unaligned([4.; 3]);
            assert_eq!(tri_patch_size(segments, f, v), S_OK);
            assert_eq!((f.read_unaligned(), v.read_unaligned()), (16, 15));
            assert_eq!(tri_patch_size([65535.; 3].as_ptr(), f, v), S_OK);
            assert_eq!(
                (f.read_unaligned(), v.read_unaligned()),
                (4_294_836_225, 2_147_516_416)
            );
            for size in [tri_patch_size, rect_patch_size] {
                for invalid in [0., -1., 1.25, f32::INFINITY, f32::NAN, 65536.] {
                    assert_eq!(size([invalid; 4].as_ptr(), f, v), D3DERR_INVALIDCALL);
                }
                assert_eq!(size([1., 1., 2., 1.].as_ptr(), f, v), D3DERR_INVALIDCALL);
                assert_eq!(size(null(), f, v), D3DERR_INVALIDCALL);
                assert_eq!(size([1.; 4].as_ptr(), f, null_mut()), D3DERR_INVALIDCALL);
                assert_eq!(size([1.; 4].as_ptr(), null_mut(), v), D3DERR_INVALIDCALL);
            }
            assert_eq!(
                (f.read_unaligned(), v.read_unaligned()),
                (4_294_836_225, 2_147_516_416)
            );
            assert_eq!((result[0], result[9]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn patch_allocation_counts_require_integral_compatible_edges_and_fit_both_dwords() {
        unsafe {
            let (mut faces, mut points) = (0, 0);
            // Largest horizontal strip whose two output counts both fit.
            let u = 2_147_483_520.0;
            assert_eq!(
                rect_patch_size([u, 1., u, 1.].as_ptr(), &mut faces, &mut points),
                S_OK
            );
            assert_eq!((faces, points), (4_294_967_040, 4_294_967_042));
            for edges in [
                [2., 3., 2., 1.],
                [1.5, 2., 1.5, 2.],
                [u, 2., u, 2.],
                [4_294_967_040.; 4],
            ] {
                assert_eq!(
                    rect_patch_size(edges.as_ptr(), &mut faces, &mut points),
                    D3DERR_INVALIDCALL
                );
            }
            for edges in [[3., 2., 3.], [1.5; 3], [4_294_967_040.; 3]] {
                assert_eq!(
                    tri_patch_size(edges.as_ptr(), &mut faces, &mut points),
                    D3DERR_INVALIDCALL
                );
            }
            assert_eq!((faces, points), (4_294_967_040, 4_294_967_042));
        }
    }

    // ID3DXBaseMesh with unaligned buffers, nonzero POSITION offset and
    // FLOAT4 normals. The backing storage belongs to the test caller.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct TestMesh {
        table: *const usize,
        vertices: *mut u8,
        indices: *mut u8,
        wide: bool,
        fail_slot: usize,
        locks: u32,
        position_type: u8,
        normal_type: u8,
        attributes: u32,
        reps: [u32; 6],
    }

    unsafe extern "win64" fn method<const N: usize>(
        this: u64,
        a: u64,
        b: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let obj = this as *mut TestMesh;
        let mut state = obj.read_unaligned();
        if (15..=18).contains(&N) {
            state.locks = state.locks << 8 | N as u32;
            obj.write_unaligned(state);
        }
        if N == state.fail_slot {
            return crate::types::E_FAIL as u64;
        }
        match N {
            4 => return 2,
            5 => return 6,
            6 => return 3,
            7 => {
                let out = a as *mut Element;
                out.write_unaligned(Element {
                    offset: 4,
                    elem_type: state.position_type,
                    ..Element::default()
                });
                out.add(1).write_unaligned(Element {
                    offset: 16,
                    elem_type: state.normal_type,
                    usage: 3,
                    ..Element::default()
                });
                out.add(2).write_unaligned(END);
            }
            8 => return 32,
            9 => return state.wide as u64,
            15 => (b as *mut *mut u8).write_unaligned(state.vertices),
            17 => (b as *mut *mut u8).write_unaligned(state.indices),
            19 => {
                (b as *mut u32).write_unaligned(state.attributes);
                if a != 0 && state.attributes == 2 {
                    (a as *mut [[u32; 5]; 2]).write_unaligned([[7, 0, 1, 0, 3], [9, 1, 1, 3, 3]]);
                }
            }
            21 => (b as *mut [u32; 6]).write_unaligned(state.reps),
            _ => {}
        }
        0
    }

    fn fixture(wide: bool, positions: [[f32; 3]; 6], test: impl FnOnce(*mut c_void, *mut u8)) {
        let mut table = [0usize; 22];
        table[4] = method::<4> as *const () as usize;
        table[5] = method::<5> as *const () as usize;
        table[7] = method::<7> as *const () as usize;
        table[8] = method::<8> as *const () as usize;
        table[9] = method::<9> as *const () as usize;
        table[15] = method::<15> as *const () as usize;
        table[16] = method::<16> as *const () as usize;
        table[17] = method::<17> as *const () as usize;
        table[18] = method::<18> as *const () as usize;
        table[19] = method::<19> as *const () as usize;
        table[21] = method::<21> as *const () as usize;
        let table = crate::com::register_vtable(table);
        let mut data = [0xccu8; 194];
        let mut index_data = [0xccu8; 26];
        let vertices = data.as_mut_ptr().wrapping_add(1);
        let indices = index_data.as_mut_ptr().wrapping_add(1);
        unsafe {
            for (i, position) in positions.iter().enumerate() {
                vertices
                    .add(i * 32 + 4)
                    .cast::<[f32; 3]>()
                    .write_unaligned(*position);
                if wide {
                    indices.cast::<u32>().add(i).write_unaligned(i as u32);
                } else {
                    indices.cast::<u16>().add(i).write_unaligned(i as u16);
                }
            }
            let mut instance = [0u8; size_of::<TestMesh>() + 1];
            let mesh = instance.as_mut_ptr().add(1).cast::<TestMesh>();
            mesh.write_unaligned(TestMesh {
                table: table.as_ptr(),
                vertices,
                indices,
                wide,
                fail_slot: 0,
                locks: 0,
                position_type: 2,
                normal_type: 3,
                attributes: 2,
                reps: [3, 5, 2, 3, 4, 5],
            });
            test(mesh.cast(), vertices);
        }
        assert_eq!(
            (data[0], data[193], index_data[0], index_data[25]),
            (0xcc, 0xcc, 0xcc, 0xcc)
        );
    }

    const LAYERS: [[f32; 3]; 6] = [
        [0., 0., 2.],
        [1., 0., 2.],
        [0., 1., 2.],
        [0., 0., 1.],
        [1., 0., 1.],
        [0., 1., 1.],
    ];

    #[test]
    fn ray_hits_keep_traversal_order_and_nearest_outputs_separate() {
        for wide in [false, true] {
            fixture(wide, LAYERS, |mesh, _| unsafe {
                let state = mesh.cast::<TestMesh>();
                let dir = D3DXVECTOR3 {
                    x: 0.,
                    y: 0.,
                    z: 1.,
                };
                let pos = D3DXVECTOR3 {
                    x: 0.25,
                    y: 0.5,
                    z: 0.,
                };
                let mut bytes = [0xccu8; 34];
                let p = bytes.as_mut_ptr().add(1);
                let hit = p.cast::<BOOL>();
                let face = p.add(4).cast::<u32>();
                let u = p.add(8).cast::<f32>();
                let v = p.add(12).cast::<f32>();
                let distance = p.add(16).cast::<f32>();
                let all_hits = p.add(20).cast::<*mut c_void>();
                let count = p.add(28).cast::<u32>();
                let cast = |subset, origin: &D3DXVECTOR3, all| {
                    intersect(
                        mesh, subset, origin, &dir, hit, face, u, v, distance, all, count,
                    )
                };
                assert_eq!(cast(None, &pos, all_hits), S_OK);
                assert_eq!(state.read_unaligned().locks, 0x0f111210);
                assert_eq!(
                    (
                        hit.read_unaligned(),
                        face.read_unaligned(),
                        count.read_unaligned()
                    ),
                    (1, 1, 2)
                );
                assert_eq!(
                    (
                        u.read_unaligned(),
                        v.read_unaligned(),
                        distance.read_unaligned()
                    ),
                    (0.25, 0.5, 1.)
                );
                let blob = all_hits.read_unaligned();
                assert!(!blob.is_null());
                assert_eq!(crate::com::com_call_slot_raw(blob, 4, &[]), Some(32));
                let records =
                    crate::com::com_call_slot_raw(blob, 3, &[]).unwrap() as *const [u32; 4];
                for (i, d) in [2.0f32, 1.].into_iter().enumerate() {
                    assert_eq!(
                        records.add(i).read_unaligned(),
                        [i as u32, 0.25f32.to_bits(), 0.5f32.to_bits(), d.to_bits()]
                    );
                }
                assert_eq!(crate::com::com_call_release(blob), 0);
                assert_eq!(cast(Some(7), &pos, null_mut()), S_OK);
                assert_eq!(
                    (
                        face.read_unaligned(),
                        distance.read_unaligned(),
                        count.read_unaligned()
                    ),
                    (0, 2., 1)
                );
                assert_eq!(cast(Some(9), &pos, null_mut()), S_OK);
                assert_eq!(
                    (
                        face.read_unaligned(),
                        distance.read_unaligned(),
                        count.read_unaligned()
                    ),
                    (1, 1., 1)
                );
                count.write_unaligned(42);
                assert_eq!(cast(Some(6), &pos, null_mut()), S_OK);
                assert_eq!((hit.read_unaligned(), count.read_unaligned()), (0, 42));
                let miss = D3DXVECTOR3 { x: 2., ..pos };
                assert_eq!(cast(None, &miss, all_hits), S_OK);
                assert_eq!((hit.read_unaligned(), count.read_unaligned()), (0, 0));
                assert!(all_hits.read_unaligned().is_null());
                assert_eq!((face.read_unaligned(), distance.read_unaligned()), (1, 1.));
                assert_eq!((bytes[0], bytes[33]), (0xcc, 0xcc));
            });
        }
    }

    #[test]
    fn normals_respect_welded_seams_and_do_not_touch_other_attributes() {
        let positions = [
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [0., 0., 0.],
            [0., 0., 1.],
            [1., 0., 0.],
        ];
        for wide in [false, true] {
            fixture(wide, positions, |mesh, data| unsafe {
                let normal = |i: usize| data.add(i * 32 + 16).cast::<[f32; 4]>().read_unaligned();
                assert_eq!(compute_normals(mesh, null()), S_OK);
                assert_eq!(mesh.cast::<TestMesh>().read_unaligned().locks, 0x110f1012);
                assert_eq!(normal(0), [0., 0., 1., 1.]);
                assert_eq!(normal(3), [0., 1., 0., 1.]);
                let adjacency = [1u32, UNUSED, UNUSED, UNUSED, UNUSED, 0];
                assert_eq!(compute_normals(mesh, adjacency.as_ptr()), S_OK);
                for i in [0usize, 1, 3, 5] {
                    let [x, y, z, w] = normal(i);
                    assert_eq!((x, w), (0., 1.));
                    assert!((y - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
                    assert_eq!(y, z);
                }
                assert_eq!(normal(2), [0., 0., 1., 1.]);
                assert_eq!(normal(4), [0., 1., 0., 1.]);
                for (i, pos) in positions.into_iter().enumerate() {
                    assert_eq!(data.add(i * 32).cast::<u32>().read_unaligned(), 0xcccccccc);
                    assert_eq!(
                        data.add(i * 32 + 4).cast::<[f32; 3]>().read_unaligned(),
                        pos
                    );
                }
            });
        }
    }

    #[test]
    fn mesh_failures_release_locks_and_leave_outputs_untouched() {
        assert_eq!(
            unsafe { compute_normals(null_mut(), null()) },
            D3DERR_INVALIDCALL
        );
        fixture(true, LAYERS, |mesh, data| unsafe {
            let state = mesh.cast::<TestMesh>();
            let obj = state.read_unaligned();
            let dir = D3DXVECTOR3 {
                x: 0.,
                y: 0.,
                z: 1.,
            };
            let pos = D3DXVECTOR3 {
                x: 0.25,
                y: 0.5,
                z: 0.,
            };
            let mut hit = 42;
            let cast = |h, subset| {
                intersect(
                    mesh,
                    subset,
                    &pos,
                    &dir,
                    h,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            assert_eq!(cast(null_mut(), None), D3DERR_INVALIDCALL);
            state.write_unaligned(TestMesh {
                fail_slot: 17,
                ..obj
            });
            assert_eq!(cast(&mut hit, None), crate::types::E_FAIL);
            assert_eq!(state.read_unaligned().locks, 0x0f1110);
            state.write_unaligned(TestMesh {
                fail_slot: 15,
                ..obj
            });
            assert_eq!(compute_normals(mesh, null()), crate::types::E_FAIL);
            assert_eq!(state.read_unaligned().locks, 0x110f12);
            state.write_unaligned(TestMesh {
                position_type: 3,
                ..obj
            });
            assert_eq!(cast(&mut hit, None), D3DERR_INVALIDCALL);
            state.write_unaligned(TestMesh {
                attributes: 0,
                ..obj
            });
            assert_eq!(cast(&mut hit, Some(0)), D3DERR_INVALIDCALL);
            state.write_unaligned(TestMesh {
                normal_type: 1,
                ..obj
            });
            assert_eq!(compute_normals(mesh, null()), D3DERR_INVALIDCALL);
            state.write_unaligned(TestMesh {
                reps: [6; 6],
                ..obj
            });
            assert_eq!(
                compute_normals(mesh, [UNUSED; 6].as_ptr()),
                D3DERR_INVALIDCALL
            );
            state.write_unaligned(obj);
            obj.indices.cast::<u32>().add(5).write_unaligned(6);
            assert_eq!(cast(&mut hit, None), D3DERR_INVALIDCALL);
            assert_eq!(state.read_unaligned().locks, 0x0f111210);
            assert_eq!(compute_normals(mesh, null()), D3DERR_INVALIDCALL);
            assert_eq!(hit, 42);
            assert_eq!(data.add(16).cast::<[u8; 16]>().read_unaligned(), [0xcc; 16]);
        });
    }
    #[test]
    fn topology_checks_reciprocity_winding_and_connected_vertex_fans() {
        let open = [UNUSED; 3];
        let quad = [[0, 1, 2], [1, 3, 2]];
        let adjacent = [[UNUSED, 1, UNUSED], [UNUSED, UNUSED, 0]];
        let validate = |t: &[[u32; 3]], n: &[[u32; 3]]| validate_topology(t, n, 6, UNUSED).unwrap();
        assert_eq!(validate(&quad, &adjacent), None);
        // The shared edge can be an attribute seam with split vertices.
        assert_eq!(validate(&[[0, 1, 2], [4, 3, 5]], &adjacent), None);
        assert_eq!(validate(&[[0, 1, 2], open], &[open, open]), None);
        assert!(validate(&[[0, 1, 2], [1, 3, 4]], &[open, open])
            .unwrap()
            .1
            .contains("bow-tie"));
        assert!(validate(&quad, &[adjacent[0], open])
            .unwrap()
            .1
            .contains("asymmetric"));
        assert!(validate(&[[0, 1, 2], [2, 3, 1]], &adjacent)
            .unwrap()
            .1
            .contains("winding"));
        assert!(validate(&quad, &[[1, 1, UNUSED], adjacent[1]]).is_some());
        for invalid in [[0, 1, 1], [2, 3, 6], [1, UNUSED, 2]] {
            assert!(validate(&[invalid], &[open]).is_some());
        }
        for invalid in [0, 1, u32::MAX - 1] {
            assert!(validate(&[[0, 1, 2]], &[[invalid, UNUSED, UNUSED]]).is_some());
        }
        // A closed fan has one connected component at its center.
        let fan = [[0, 1, 2], [0, 2, 3], [0, 3, 1]];
        let around = [[2, UNUSED, 1], [0, UNUSED, 2], [1, UNUSED, 0]];
        assert_eq!(validate(&fan, &around), None);
    }

    #[test]
    fn validation_reports_a_bow_tie_in_a_releasable_buffer() {
        for wide in [false, true] {
            fixture(wide, LAYERS, |mesh, _| unsafe {
                let obj = mesh.cast::<TestMesh>();
                let mut raw = [0xccu8; 26];
                let adjacency = raw.as_mut_ptr().add(1).cast::<u32>();
                adjacency.cast::<[u32; 6]>().write_unaligned([UNUSED; 6]);
                let mut output = [0xccu8; 10];
                let errors = output.as_mut_ptr().add(1).cast::<*mut c_void>();
                assert_eq!(
                    valid_mesh(null_mut(), adjacency, errors),
                    D3DERR_INVALIDCALL
                );
                assert_eq!(valid_mesh(mesh, null(), errors), D3DERR_INVALIDCALL);
                assert_eq!(valid_mesh(mesh, adjacency, errors), S_OK);
                assert!(errors.read_unaligned().is_null());
                let mut m = obj.read_unaligned();
                assert_eq!(m.locks, 0x1112);
                if wide {
                    m.indices
                        .cast::<[u32; 6]>()
                        .write_unaligned([0, 1, 2, 1, 3, 4]);
                } else {
                    m.indices
                        .cast::<[u16; 6]>()
                        .write_unaligned([0, 1, 2, 1, 3, 4]);
                }
                assert_eq!(valid_mesh(mesh, adjacency, errors), D3DXERR_INVALIDMESH);
                let message = errors.read_unaligned();
                assert!(!message.is_null());
                let bytes = crate::com::com_call_slot_raw(message, 4, &[]).unwrap() as usize;
                let text = crate::com::com_call_slot_raw(message, 3, &[]).unwrap() as *const u8;
                assert!((10..1024).contains(&bytes));
                let diagnostic = std::slice::from_raw_parts(text, bytes);
                assert!(diagnostic.windows(7).any(|word| word == b"bow-tie"));
                assert_eq!(diagnostic[bytes - 1], 0);
                assert_eq!(crate::com::com_call_release(message), 0);
                assert_eq!(valid_mesh(mesh, adjacency, null_mut()), D3DXERR_INVALIDMESH);
                m.fail_slot = 18;
                obj.write_unaligned(m);
                assert_eq!(
                    valid_mesh(mesh, adjacency, null_mut()),
                    crate::types::E_FAIL
                );
                assert_eq!(
                    (raw[0], raw[25], output[0], output[9]),
                    (0xcc, 0xcc, 0xcc, 0xcc)
                );
            });
        }
    }

    #[test]
    fn patch_validation_counts_word_references_and_keeps_failures_unpublished() {
        fixture(false, LAYERS, |mesh, _| unsafe {
            let object = mesh.cast::<TestMesh>();
            let mut state = object.read_unaligned();
            let mut methods = [0usize; 16];
            methods[3] = method::<4> as *const () as usize;
            methods[4] = method::<5> as *const () as usize;
            methods[6] = method::<6> as *const () as usize;
            methods[14] = method::<17> as *const () as usize;
            methods[15] = method::<18> as *const () as usize;
            let methods = crate::com::register_vtable(methods);
            state.table = methods.as_ptr();
            object.write_unaligned(state);
            let indices = state.indices.cast::<[u16; 6]>();
            let mut out = [0xcdu8; 18];
            let vertices = out.as_mut_ptr().add(1).cast::<u32>();
            let patches = vertices.add(1);
            let errors = patches.add(1).cast::<*mut c_void>();
            assert_eq!(
                D3DXValidPatchMesh(mesh, null_mut(), patches, errors),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXValidPatchMesh(mesh, vertices, vertices, errors),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out, [0xcd; 18]);
            indices.write_unaligned([0, 0, 2, 3, 4, 5]);
            assert_eq!(D3DXValidPatchMesh(mesh, vertices, patches, errors), S_OK);
            assert_eq!(
                (vertices.read_unaligned(), patches.read_unaligned()),
                (0, 0)
            );
            assert!(errors.read_unaligned().is_null());
            assert_eq!(object.read_unaligned().locks, 0x1112);
            indices.write_unaligned([0, 6, 7, 3, u16::MAX, 5]);
            assert_eq!(
                D3DXValidPatchMesh(mesh, vertices, patches, errors),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                (vertices.read_unaligned(), patches.read_unaligned()),
                (3, 2)
            );
            let message = errors.read_unaligned();
            assert!(!message.is_null());
            let size = crate::com::com_call_slot_raw(message, 4, &[]).unwrap() as usize;
            let ptr = crate::com::com_call_slot_raw(message, 3, &[]).unwrap() as *const u8;
            let text = std::slice::from_raw_parts(ptr, size);
            assert!(text.windows(7).any(|v| v == b"index 6"));
            assert_eq!(text.last(), Some(&0));
            assert_eq!(crate::com::com_call_release(message), 0);
            out.fill(0xcd);
            indices.write_unaligned([0, 6, 2, 3, 6, 5]);
            assert_eq!(
                D3DXValidPatchMesh(mesh, vertices, patches, errors),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out, [0xcd; 18]);
            for slot in [17, 18] {
                state.fail_slot = slot;
                object.write_unaligned(state);
                indices.write_unaligned([0, 1, 2, 3, 4, 5]);
                assert_eq!(
                    D3DXValidPatchMesh(mesh, vertices, patches, errors),
                    crate::types::E_FAIL
                );
                assert_eq!(out, [0xcd; 18]);
                assert_eq!(
                    object.read_unaligned().locks,
                    if slot == 17 { 17 } else { 0x1112 }
                );
            }
        })
    }

    // Independent LRU model: oldest entry at the front, disjoint from
    // the optimizer's fixed-array implementation.
    fn cache_misses(input: &[[u32; 3]], order: &[u32]) -> usize {
        let mut recent = std::collections::VecDeque::new();
        let mut misses = 0;
        for &id in order {
            for v in input[id as usize] {
                if let Some(at) = recent.iter().position(|&old| old == v) {
                    recent.remove(at);
                } else {
                    misses += 1;
                    if recent.len() == 12 {
                        recent.pop_front();
                    }
                }
                recent.push_back(v);
            }
        }
        misses
    }

    #[test]
    fn cache_order_and_first_use_remaps_survive_cycles_sparse_inputs_and_aliasing() {
        let mut seed = 1979u32;
        for width in [5u32, 8, 12] {
            let mut faces = Vec::new();
            for y in 1..width {
                for x in 1..width {
                    let i = (y - 1) * width + x - 1;
                    faces.push([i, i + 1, i + width]);
                    faces.push([i + width, i + 1, i + width + 1]);
                }
            }
            faces.push([1, 1, 1]);
            let nf = faces.len();
            let nv = (width * width + 5) as usize;
            let identity = (0..nf as u32).collect::<Vec<_>>();
            for iteration in 0..6 {
                for i in 0..nf {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    faces.swap(i, seed as usize % nf);
                }
                let order = face_order(&faces, nv as u32).unwrap();
                let mut permutation = order.clone();
                permutation.sort_unstable();
                assert_eq!(permutation, identity);
                assert!(cache_misses(&faces, &order) <= cache_misses(&faces, &identity));
                assert_eq!(face_order(&faces, nv as u32).unwrap(), order);
                let mut expected = Vec::new();
                for &id in &order {
                    for v in faces[id as usize] {
                        if !expected.contains(&v) {
                            expected.push(v);
                        }
                    }
                }
                assert_eq!(expected.len() + 5, nv);
                expected.resize(nv, UNUSED);
                for wide in [0, 1] {
                    let mut bytes = vec![0xcdu8; nf * 12 + 2];
                    let p = unsafe { bytes.as_mut_ptr().add(1) };
                    for optimize_faces_first in [true, false] {
                        for (i, &id) in identity.iter().enumerate() {
                            let f = if optimize_faces_first {
                                faces[id as usize]
                            } else {
                                faces[order[i] as usize]
                            };
                            unsafe {
                                if wide != 0 {
                                    p.cast::<[u32; 3]>().add(i).write_unaligned(f);
                                } else {
                                    p.cast::<[u16; 3]>()
                                        .add(i)
                                        .write_unaligned(f.map(|v| v as u16));
                                }
                            }
                        }
                        let operation = if optimize_faces_first {
                            optimize_faces
                        } else {
                            optimize_vertices
                        };
                        let result = if optimize_faces_first {
                            &order
                        } else {
                            &expected
                        };
                        unsafe {
                            assert_eq!(
                                operation(p.cast(), nf as u32, nv as u32, wide, p.cast()),
                                S_OK
                            );
                            for (i, &value) in result.iter().enumerate() {
                                assert_eq!(
                                    p.cast::<u32>().add(i).read_unaligned(),
                                    value,
                                    "iteration {iteration}, width {width}, element {i}"
                                );
                            }
                        }
                    }
                    assert_eq!((bytes[0], bytes[nf * 12 + 1]), (0xcd, 0xcd));
                }
            }
        }
    }
}
