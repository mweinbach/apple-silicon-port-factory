// SPDX-License-Identifier: LGPL-2.1-or-later
//! CPU mesh partitioning and concatenation. Wine 12.0-rc2 specifies the ABI
//! in include/d3dx9mesh.h. Its d3dx9_43.spec leaves both routines unbound.
//! Buffer layouts, remap directions and optional matrix arrays follow the
//! Microsoft Learn entries for D3DXSplitMesh and D3DXConcatenateMeshes.

use super::image::D3DXERR_INVALIDDATA;
use super::math::{mat_inv_val, D3DXMATRIX};
use super::mesh::{Layout, END, MAX_DECLARATION, TYPE_SIZE};
use super::mesh_cpu::{read_triangles, reserve, Mesh, BASE_LOCK_INDEX, BASE_LOCK_VERTEX};
use super::mesh_object::{
    convert_vertices, index_bytes, pack, ranges, unpack, D3DXCreateMesh, Interface, MAX_BUFFER,
};
use super::{blob, checked_range, D3DERR_INVALIDCALL, D3DVERTEXELEMENT9 as Element};
use crate::types::{E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};

type Object = *mut c_void;
type Hr<T = ()> = Result<T, HRESULT>;
const READONLY: u32 = 0x10;
const INDEX32: u32 = 1;

fn size(count: usize, stride: usize) -> Hr<usize> {
    if count == 0 || stride == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    count
        .checked_mul(stride)
        .filter(|&n| n <= MAX_BUFFER)
        .ok_or(E_OUTOFMEMORY)
}

pub(super) unsafe fn device(mesh: Mesh) -> Hr<Interface> {
    let mut raw = null_mut();
    mesh.request(10, addr_of_mut!(raw) as u64, 0)?;
    Interface::adopt(raw)
}

/// Fully owned, tightly strided stream-zero data. Never borrow guest memory
/// across calls to the device or an input mesh.
pub(super) struct Geometry {
    pub(super) layout: Layout,
    pub(super) vertices: Vec<u8>,
    pub(super) faces: Vec<[u32; 3]>,
    pub(super) attributes: Vec<u32>,
    pub(super) options: u32,
}

impl Geometry {
    pub(super) unsafe fn read(mesh: Mesh) -> Hr<Self> {
        let mut geometry = Self::read_base(mesh)?;
        let nf = geometry.faces.len();
        geometry.attributes = mesh.with_buffer(24, READONLY, |p| {
            let p = p.cast::<u32>();
            checked_range(p, nf, false)?;
            let mut result = reserve(nf)?;
            for i in 0..nf {
                result.push(p.add(i).read_unaligned());
            }
            Ok(result)
        })?;
        Ok(geometry)
    }

    // ID3DXBaseMesh has no attribute buffer methods.
    pub(super) unsafe fn read_base(mesh: Mesh) -> Hr<Self> {
        let nf = mesh.get(4)?;
        let nv = mesh.get(5)?;
        let stride = mesh.get(8)? as usize;
        let options = mesh.get(9)?;
        size(nf as usize, size_of::<[u32; 3]>())?;
        let len = size(nv as usize, stride)?;
        let elements = mesh.declaration(false)?;
        let layout = Layout::read(elements.as_ptr())?;
        if layout.stride == 0 || layout.stride > stride {
            return Err(D3DERR_INVALIDCALL);
        }
        let faces = mesh.with_buffer(BASE_LOCK_INDEX, READONLY, |p| {
            read_triangles(p.cast(), nf, nv, options & INDEX32 != 0)
        })?;
        let vertices = mesh.with_buffer(BASE_LOCK_VERTEX, READONLY, |p| {
            checked_range(p, len, false)?;
            let mut data = reserve(nv as usize * layout.stride)?;
            data.resize(nv as usize * layout.stride, 0u8);
            if layout.stride == stride {
                std::ptr::copy(p, data.as_mut_ptr(), len);
            } else {
                // A caller-owned mesh may pad its records beyond the last
                // declaration field. Preserve all declared byte offsets.
                for (i, dst) in data.chunks_exact_mut(layout.stride).enumerate() {
                    std::ptr::copy(p.add(i * stride), dst.as_mut_ptr(), dst.len());
                }
            }
            Ok(data)
        })?;
        Ok(Self {
            layout,
            vertices,
            faces,
            attributes: Vec::new(),
            options,
        })
    }

    pub(super) unsafe fn create(&self, device: Object, options: u32) -> Hr<Interface> {
        let nf = self.faces.len();
        size(nf, size_of::<[u32; 3]>())?;
        let stride = self.layout.stride;
        if stride == 0 || self.vertices.len() % stride != 0 || self.attributes.len() != nf {
            return Err(D3DERR_INVALIDCALL);
        }
        let nv = self.vertices.len() / stride;
        size(nv, stride)?;
        if self.faces.iter().flatten().any(|&i| i as usize >= nv) {
            return Err(D3DERR_INVALIDCALL);
        }
        // Only write the exact size of the newly created buffer, even
        // when this Geometry was assembled by another CPU mesh operation.
        let layout = Layout::read(self.layout.elements.as_ptr())?;
        if layout.stride != stride || layout.count != self.layout.count {
            return Err(D3DERR_INVALIDCALL);
        }
        let indices = index_bytes(&self.faces, options)?;
        let table = ranges(&self.faces, &self.attributes)?;
        let mut raw = null_mut();
        let hr = D3DXCreateMesh(
            nf as u32,
            nv as u32,
            options,
            layout.elements.as_ptr(),
            device,
            &mut raw,
        );
        if hr < 0 {
            return Err(hr);
        }
        let result = Interface::adopt(raw)?;
        let mesh = Mesh(raw);
        for (slot, bytes) in [
            (BASE_LOCK_VERTEX, &self.vertices),
            (BASE_LOCK_INDEX, &indices),
        ] {
            mesh.with_buffer(slot, 0, |p| {
                checked_range(p, bytes.len(), true)?;
                std::ptr::copy(bytes.as_ptr(), p, bytes.len());
                Ok(())
            })?;
        }
        mesh.with_buffer(24, 0, |p| {
            let p = p.cast::<u32>();
            checked_range(p, nf, true)?;
            for (i, &v) in self.attributes.iter().enumerate() {
                p.add(i).write_unaligned(v);
            }
            Ok(())
        })?;
        mesh.request(28, table.as_ptr() as u64, table.len() as u64)?;
        Ok(result)
    }
}

const UNUSED: u32 = u32::MAX;

struct Part {
    start: usize,
    end: usize,
    vertices: usize,
}

// Keep source face order and take the longest prefix that fits each part.
// Count distinct vertex indices, including on degenerate triangles. The
// stamp array avoids clearing a full vertex map for each individual part.
fn partition(geometry: &Geometry, max: usize) -> Hr<Vec<Part>> {
    let count = geometry.vertices.len() / geometry.layout.stride;
    let mut seen = reserve(count)?;
    seen.resize(count, UNUSED);
    let mut parts = Vec::new();
    let mut start = 0;
    let mut vertices = 0;
    for (i, face) in geometry.faces.iter().enumerate() {
        let mut fresh = 0;
        let mut unique = 0;
        for (corner, &v) in face.iter().enumerate() {
            if !face[..corner].contains(&v) {
                unique += 1;
                fresh += usize::from(seen[v as usize] != start as u32);
            }
        }
        if unique > max {
            return Err(D3DERR_INVALIDCALL);
        }
        if vertices + fresh > max {
            size(parts.len() + 1, size_of::<Part>())?;
            parts.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            parts.push(Part {
                start,
                end: i,
                vertices,
            });
            start = i;
            vertices = unique;
        } else {
            vertices += fresh;
        }
        for &v in face {
            seen[v as usize] = start as u32;
        }
    }
    size(parts.len() + 1, size_of::<Part>())?;
    parts.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    parts.push(Part {
        start,
        end: geometry.faces.len(),
        vertices,
    });
    Ok(parts)
}

impl Part {
    fn gather(
        &self,
        input: &Geometry,
        options: u32,
        lookup: &mut [u32],
    ) -> Hr<(Geometry, Vec<u32>)> {
        let n = self.end - self.start;
        let stride = input.layout.stride;
        let mut result = Geometry {
            layout: input.layout,
            options,
            faces: reserve(n)?,
            attributes: reserve(n)?,
            vertices: reserve(size(self.vertices, stride)?)?,
        };
        let mut remap = reserve(self.vertices)?;
        for face in &input.faces[self.start..self.end] {
            result.faces.push(face.map(|v| {
                let local = &mut lookup[v as usize];
                if *local == UNUSED {
                    *local = remap.len() as u32;
                    remap.push(v);
                    let offset = v as usize * stride;
                    result
                        .vertices
                        .extend_from_slice(&input.vertices[offset..offset + stride]);
                }
                *local
            }));
        }
        for &v in &remap {
            lookup[v as usize] = UNUSED;
        }
        result
            .attributes
            .extend_from_slice(&input.attributes[self.start..self.end]);
        Ok((result, remap))
    }

    fn neighbor(&self, value: u32) -> u32 {
        if (self.start..self.end).contains(&(value as usize)) {
            value - self.start as u32
        } else {
            UNUSED
        }
    }
}

// A split remap is a native pointer table followed by all DWORD arrays in
// the SAME ID3DXBuffer. Fully size the Vec before taking interior pointers.
// blob::new moves only the Vec header and retains the allocation.
struct Remaps {
    data: Vec<u8>,
    next: usize,
}

impl Remaps {
    fn new(requested: bool, parts: usize, words: usize) -> Hr<Self> {
        if !requested {
            return Ok(Self {
                data: Vec::new(),
                next: 0,
            });
        }
        let next = size(parts, size_of::<usize>())?;
        let length = next
            .checked_add(size(words, size_of::<u32>())?)
            .filter(|&n| n <= MAX_BUFFER)
            .ok_or(E_OUTOFMEMORY)?;
        let mut data = reserve(length)?;
        data.resize(length, 0);
        Ok(Self { data, next })
    }

    fn push(&mut self, index: usize, values: impl Iterator<Item = u32>) -> Hr {
        if self.data.is_empty() {
            return Ok(());
        }
        let ptr = self.data.as_ptr().wrapping_add(self.next) as usize;
        let at = index * size_of::<usize>();
        self.data
            .get_mut(at..at + size_of::<usize>())
            .ok_or(D3DERR_INVALIDCALL)?
            .copy_from_slice(&ptr.to_le_bytes());
        for value in values {
            self.data
                .get_mut(self.next..self.next + 4)
                .ok_or(D3DERR_INVALIDCALL)?
                .copy_from_slice(&value.to_le_bytes());
            self.next += 4;
        }
        Ok(())
    }
}

struct SplitOutputs {
    count: *mut u32,
    meshes: *mut Object,
    adjacency: *mut Object,
    faces: *mut Object,
    vertices: *mut Object,
}

impl SplitOutputs {
    fn check(&self) -> Hr {
        checked_range(self.count, 1, true)?;
        checked_range(self.meshes, 1, true)?;
        let buffers = [self.meshes, self.adjacency, self.faces, self.vertices];
        for (i, &p) in buffers.iter().enumerate() {
            if p.is_null() {
                continue;
            }
            checked_range(p, 1, true)?;
            let p = p as usize;
            let count = self.count as usize;
            if p < count.saturating_add(4) && count < p.saturating_add(size_of::<Object>())
                || buffers[..i]
                    .iter()
                    .any(|&q| !q.is_null() && p.abs_diff(q as usize) < size_of::<Object>())
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        Ok(())
    }
}

unsafe fn split(
    mesh: Mesh,
    adjacency: *const u32,
    max_size: u32,
    options: u32,
    out: SplitOutputs,
) -> Hr {
    out.check()?;
    if max_size == 0 || adjacency.is_null() || options & 0xfffe_3000 != 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    let input = Geometry::read(mesh)?;
    let nf = input.faces.len();
    checked_range(adjacency, 3 * nf, false)?;
    let mut neighbors = reserve(3 * nf)?;
    for i in 0..3 * nf {
        let v = adjacency.add(i).read_unaligned();
        if v != UNUSED
            && (v as usize >= nf || v as usize == i / 3 || neighbors[(i / 3) * 3..i].contains(&v))
        {
            return Err(D3DXERR_INVALIDDATA);
        }
        neighbors.push(v);
    }
    for (i, &v) in neighbors.iter().enumerate() {
        if v == UNUSED {
            continue;
        }
        let start = 3 * v as usize;
        if !neighbors[start..start + 3].contains(&((i / 3) as u32)) {
            return Err(D3DXERR_INVALIDDATA);
        }
    }
    let max = if options & INDEX32 == 0 {
        max_size.min(u16::MAX as u32)
    } else {
        max_size
    };
    let parts = partition(&input, max as usize)?;
    let n = parts.len();
    let total = parts
        .iter()
        .try_fold(0usize, |sum, p| sum.checked_add(p.vertices))
        .ok_or(E_OUTOFMEMORY)?;
    size(total, input.layout.stride)?;
    let mut adjacency = Remaps::new(!out.adjacency.is_null(), n, 3 * nf)?;
    let mut faces = Remaps::new(!out.faces.is_null(), n, nf)?;
    let mut vertices = Remaps::new(!out.vertices.is_null(), n, total)?;
    let mut pointers = reserve(size(n, size_of::<Object>())?)?;
    let mut meshes = reserve(n)?;
    let mut lookup = reserve(input.vertices.len() / input.layout.stride)?;
    lookup.resize(input.vertices.len() / input.layout.stride, UNUSED);
    {
        let device = device(mesh)?;
        for (i, part) in parts.into_iter().enumerate() {
            let (geometry, remap) = part.gather(&input, options, &mut lookup)?;
            vertices.push(i, remap.into_iter())?;
            faces.push(i, (part.start..part.end).map(|f| f as u32))?;
            adjacency.push(
                i,
                neighbors[3 * part.start..3 * part.end]
                    .iter()
                    .map(|&v| part.neighbor(v)),
            )?;
            let object = geometry.create(device.ptr(), geometry.options)?;
            pointers.extend_from_slice(&(object.ptr() as usize).to_le_bytes());
            meshes.push(object);
        }
    }
    // Own every submesh until the last device call and validation succeeds.
    // The caller then owns one reference to each mesh and each output blob.
    out.check()?;
    for (dst, bytes) in [
        (out.meshes, pointers),
        (out.adjacency, adjacency.data),
        (out.faces, faces.data),
        (out.vertices, vertices.data),
    ] {
        if !dst.is_null() {
            dst.write_unaligned(blob::new(bytes));
        }
    }
    for mesh in meshes {
        mesh.into_raw();
    }
    out.count.write_unaligned(n as u32);
    Ok(())
}

pub unsafe extern "win64" fn D3DXSplitMesh(
    mesh: *mut c_void,
    adjacency: *const u32,
    max_size: u32,
    options: u32,
    count: *mut u32,
    meshes: *mut *mut c_void,
    adjacency_out: *mut *mut c_void,
    face_remap: *mut *mut c_void,
    vertex_remap: *mut *mut c_void,
) -> HRESULT {
    split(
        Mesh(mesh),
        adjacency,
        max_size,
        options,
        SplitOutputs {
            count,
            meshes,
            adjacency: adjacency_out,
            faces: face_remap,
            vertices: vertex_remap,
        },
    )
    .err()
    .unwrap_or(S_OK)
}

// Width of each D3DDECLTYPE after unpacking. Incompatible encodings of a
// shared semantic promote to a FLOATn able to hold the widest input.
const LANES: [u8; 17] = [1, 2, 3, 4, 4, 4, 2, 4, 4, 2, 4, 2, 4, 3, 3, 2, 4];

fn same_field(a: &Element, b: &Element) -> bool {
    a.usage == b.usage && a.usage_index == b.usage_index
}

fn validate(layout: &Layout) -> Hr {
    if layout.count == 0 || layout.count >= MAX_DECLARATION - 1 {
        return Err(D3DERR_INVALIDCALL);
    }
    for (i, a) in layout.attributes().iter().enumerate() {
        if a.usage > 13 || a.usage_index > 15 || a.method != 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let start = usize::from(a.offset);
        let end = start + usize::from(TYPE_SIZE[a.elem_type as usize]);
        for b in &layout.attributes()[..i] {
            let other = usize::from(b.offset);
            if same_field(a, b)
                || start < other + usize::from(TYPE_SIZE[b.elem_type as usize]) && other < end
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
    }
    Ok(())
}

fn combined(inputs: &[Input]) -> Hr<Layout> {
    let first = &inputs.first().ok_or(D3DERR_INVALIDCALL)?.geometry.layout;
    if inputs
        .iter()
        .all(|input| input.geometry.layout.attributes() == first.attributes())
    {
        return Ok(*first);
    }
    let mut elements = [END; MAX_DECLARATION];
    let mut count = 0;
    for input in inputs {
        for field in input.geometry.layout.attributes() {
            if let Some(current) = elements[..count].iter_mut().find(|e| same_field(e, field)) {
                if current.elem_type != field.elem_type {
                    let n = LANES[current.elem_type as usize].max(LANES[field.elem_type as usize]);
                    current.elem_type = n - 1;
                }
            } else {
                if count >= MAX_DECLARATION - 2 {
                    return Err(D3DERR_INVALIDCALL);
                }
                elements[count] = *field;
                count += 1;
            }
        }
    }
    let mut offset = 0;
    for e in &mut elements[..count] {
        e.offset = offset;
        offset += TYPE_SIZE[e.elem_type as usize];
    }
    // At most 63 fields, initially terminated, and types checked on input.
    unsafe { Layout::read(elements.as_ptr()) }
}

unsafe fn matrix(array: *const D3DXMATRIX, i: usize) -> Hr<Option<D3DXMATRIX>> {
    if array.is_null() {
        return Ok(None);
    }
    let p = array.wrapping_add(i);
    checked_range(p, 1, false)?;
    let value = p.read_unaligned();
    if !value.m.iter().flatten().all(|f| f.is_finite()) {
        crate::report_boundary_nan(
            "D3DXConcatenateMeshes",
            p as usize,
            size_of::<D3DXMATRIX>(),
            "non-finite matrix",
        );
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(Some(value))
}

struct Input {
    geometry: Geometry,
    transform: Option<D3DXMATRIX>,
    texture: Option<D3DXMATRIX>,
}

impl Input {
    unsafe fn read(
        mesh: Mesh,
        transform: Option<D3DXMATRIX>,
        texture: Option<D3DXMATRIX>,
    ) -> Hr<Self> {
        let mut geometry = Geometry::read(mesh)?;
        validate(&geometry.layout)?;
        // SetAttributeTable may have installed ranges separately from the
        // per-face buffer. Preserve those IDs when the table is present.
        let mut table = mesh.attribute_table_or_empty(geometry.faces.len() as u32)?;
        table.sort_unstable_by_key(|range| range[1]);
        let mut previous = 0;
        for [id, start, count, first, vertices] in table {
            let end = start.checked_add(count).ok_or(D3DERR_INVALIDCALL)?;
            let vertex_end = first.checked_add(vertices).ok_or(D3DERR_INVALIDCALL)?;
            if start < previous
                || end as usize > geometry.faces.len()
                || vertex_end as usize > geometry.vertices.len() / geometry.layout.stride
            {
                return Err(D3DERR_INVALIDCALL);
            }
            geometry.attributes[start as usize..end as usize].fill(id);
            previous = end;
        }
        Ok(Self {
            geometry,
            transform,
            texture,
        })
    }

    fn append(self, out: &mut Geometry) -> Hr {
        let base = (out.vertices.len() / out.layout.stride) as u32;
        let input = &self.geometry;
        let count = input.vertices.len() / input.layout.stride;
        if self.transform.is_some() || self.texture.is_some() {
            let mut normal = None;
            let start = out.vertices.len();
            out.vertices.resize(start + count * out.layout.stride, 0);
            for src in input.layout.attributes() {
                let Some(dst) = out.layout.attributes().iter().find(|e| same_field(e, src)) else {
                    continue;
                };
                let matrix = match src.usage {
                    0 | 6 | 7 => self.transform.as_ref(),
                    3 => {
                        if let Some(transform) = &self.transform {
                            if normal.is_none() {
                                // Normals transform by the inverse transpose
                                // under D3DX's row-vector convention.
                                let (inverse, _) =
                                    mat_inv_val(transform).ok_or(D3DERR_INVALIDCALL)?;
                                normal = Some(D3DXMATRIX {
                                    m: std::array::from_fn(|row| {
                                        std::array::from_fn(|column| inverse.m[column][row])
                                    }),
                                });
                            }
                        }
                        normal.as_ref()
                    }
                    5 => self.texture.as_ref(),
                    9 if self.transform.is_some() => {
                        log::warn!("D3DXConcatenateMeshes cannot apply a geometry matrix to POSITIONT data");
                        return Err(D3DERR_INVALIDCALL);
                    }
                    _ => None,
                };
                let a = TYPE_SIZE[src.elem_type as usize] as usize;
                let b = TYPE_SIZE[dst.elem_type as usize] as usize;
                for i in 0..count {
                    let from = i * input.layout.stride + src.offset as usize;
                    let to = start + i * out.layout.stride + dst.offset as usize;
                    let input = &input.vertices[from..from + a];
                    let output = &mut out.vertices[to..to + b];
                    if matrix.is_none() && src.elem_type == dst.elem_type {
                        output.copy_from_slice(input);
                    } else {
                        let mut values = unpack(src.elem_type, input)?;
                        if let Some(matrix) = matrix {
                            values = transform_field(src, matrix, values)?;
                        }
                        pack(dst.elem_type, values, output)?;
                    }
                }
            }
        } else {
            let vertices = convert_vertices(
                self.geometry.vertices,
                count as u32,
                &self.geometry.layout,
                &out.layout,
            )?;
            out.vertices.extend_from_slice(&vertices);
        }
        for face in self.geometry.faces {
            out.faces.push(face.map(|v| base + v));
        }
        out.attributes.extend_from_slice(&self.geometry.attributes);
        Ok(())
    }
}

fn transform_field(field: &Element, matrix: &D3DXMATRIX, mut v: [f32; 4]) -> Hr<[f32; 4]> {
    let direction = matches!(field.usage, 3 | 6 | 7);
    let w = v[3];
    if direction {
        v[3] = 0.;
    }
    let mut out: [f32; 4] = std::array::from_fn(|i| {
        v[0] * matrix.m[0][i]
            + v[1] * matrix.m[1][i]
            + v[2] * matrix.m[2][i]
            + v[3] * matrix.m[3][i]
    });
    if direction {
        // Preserve any handedness stored alongside a three-vector.
        out[3] = w;
    } else if LANES[field.elem_type as usize] < 4 {
        if out[3] == 0. {
            return Err(D3DERR_INVALIDCALL);
        }
        let divisor = out[3];
        for x in &mut out[..3] {
            *x /= divisor;
        }
        out[3] = 1.;
    }
    if !out.iter().all(|x| x.is_finite()) {
        crate::report_boundary_nan(
            "D3DXConcatenateMeshes",
            out.as_ptr() as usize,
            size_of::<[f32; 4]>(),
            "non-finite transformed attribute",
        );
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(out)
}

unsafe fn concatenate(
    meshes: *const Object,
    count: u32,
    options: u32,
    transforms: *const D3DXMATRIX,
    textures: *const D3DXMATRIX,
    declaration: *const Element,
    device: Object,
    out: *mut Object,
) -> Hr {
    if count == 0 || device.is_null() || options & 0xfffe_3000 != 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    checked_range(out, 1, true)?;
    size(count as usize, size_of::<Input>())?;
    checked_range(meshes, count as usize, false)?;
    let explicit = if declaration.is_null() {
        None
    } else {
        let layout = Layout::read(declaration)?;
        validate(&layout)?;
        Some(layout)
    };
    let mut inputs = reserve(count as usize)?;
    let (mut nv, mut nf, mut bytes) = (0usize, 0usize, 0usize);
    for i in 0..count as usize {
        let p = meshes.wrapping_add(i);
        checked_range(p, 1, false)?;
        let input = Input::read(
            Mesh(p.read_unaligned()),
            matrix(transforms, i)?,
            matrix(textures, i)?,
        )?;
        bytes += input.geometry.vertices.len();
        nv += input.geometry.vertices.len() / input.geometry.layout.stride;
        nf += input.geometry.faces.len();
        if bytes > MAX_BUFFER || nf > MAX_BUFFER / size_of::<[u32; 3]>() {
            return Err(E_OUTOFMEMORY);
        }
        inputs.push(input);
    }
    let layout = if let Some(layout) = explicit {
        layout
    } else {
        combined(&inputs)?
    };
    let mut geometry = Geometry {
        vertices: reserve(size(nv, layout.stride)?)?,
        faces: reserve(nf)?,
        attributes: reserve(nf)?,
        layout,
        options,
    };
    for source in inputs {
        source.append(&mut geometry)?;
    }
    let output = geometry.create(device, options)?;
    checked_range(out, 1, true)?;
    out.write_unaligned(output.into_raw());
    Ok(())
}

pub unsafe extern "win64" fn D3DXConcatenateMeshes(
    meshes: *const *mut c_void,
    mesh_count: u32,
    options: u32,
    geometry_matrices: *const D3DXMATRIX,
    texture_matrices: *const D3DXMATRIX,
    declaration: *const Element,
    device: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    concatenate(
        meshes,
        mesh_count,
        options,
        geometry_matrices,
        texture_matrices,
        declaration,
        device,
        out,
    )
    .err()
    .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::mesh_object::tests::TestDevice;
    use super::*;
    use crate::types::E_FAIL;
    use std::ptr::null;

    const ADJ: [u32; 9] = [UNUSED, 1, UNUSED, 0, 2, UNUSED, 1, UNUSED, UNUSED];
    const POS: Element = Element {
        stream: 0,
        offset: 0,
        elem_type: 2,
        method: 0,
        usage: 0,
        usage_index: 0,
    };
    const NORMAL: Element = Element {
        offset: 12,
        usage: 3,
        ..POS
    };
    const TEX: Element = Element {
        offset: 24,
        elem_type: 1,
        usage: 5,
        ..POS
    };

    unsafe fn source(device: &mut TestDevice) -> Interface {
        let layout = Layout::from_fvf(2).unwrap();
        let mut vertices = vec![0u8; 65537 * layout.stride];
        for id in [65536, 1, 2, 3, 4] {
            vertices[id * 12..id * 12 + 4].copy_from_slice(&(id as f32).to_le_bytes());
        }
        Geometry {
            layout,
            vertices,
            faces: vec![[65536, 1, 2], [2, 1, 3], [3, 1, 4]],
            attributes: vec![7, 7, 11],
            options: 0x111,
        }
        .create(device.ptr(), 0x111)
        .unwrap()
    }

    unsafe fn buffer(object: Object) -> (*const u8, usize) {
        let p = crate::com::com_call_slot_raw(object, 3, &[]).unwrap() as *const u8;
        let n = crate::com::com_call_slot_raw(object, 4, &[]).unwrap() as usize;
        (p, n)
    }

    unsafe fn maps(object: Object, values: [&[u32]; 2]) {
        let (ptr, size) = buffer(object);
        let mut offset = 16;
        for (i, row) in values.iter().enumerate() {
            let data = ptr.cast::<*const u32>().add(i).read_unaligned();
            assert_eq!(data, ptr.add(offset).cast::<u32>());
            for &value in *row {
                assert_eq!(ptr.add(offset).cast::<u32>().read_unaligned(), value);
                offset += 4;
            }
        }
        assert_eq!(offset, size);
        assert_eq!(crate::com::com_call_release(object), 0);
    }

    #[test]
    fn split_rebases_high_indices_cuts_adjacency_and_owns_interior_remaps() {
        unsafe {
            let mut device = TestDevice::new();
            let owner = source(&mut device);
            let mut bytes = [0xcdu8; 38];
            let count = bytes.as_mut_ptr().add(1).cast::<u32>();
            let outputs = count.add(1).cast::<Object>();
            let mut input = [0xccu8; 37];
            let adjacency = input.as_mut_ptr().add(1).cast::<[u32; 9]>();
            adjacency.write_unaligned(ADJ);
            assert_eq!(
                D3DXSplitMesh(
                    owner.ptr(),
                    adjacency.cast(),
                    4,
                    0x110,
                    count,
                    outputs,
                    outputs.add(1),
                    outputs.add(2),
                    outputs.add(3)
                ),
                S_OK
            );
            assert_eq!((bytes[0], bytes[37]), (0xcd, 0xcd));
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(device.refs(), 4);
            let [meshes, neighbors, faces, vertices] =
                outputs.cast::<[Object; 4]>().read_unaligned();
            maps(
                neighbors,
                [&[UNUSED, 1, UNUSED, 0, UNUSED, UNUSED], &[UNUSED; 3]],
            );
            maps(faces, [&[0, 1], &[2]]);
            maps(vertices, [&[65536, 1, 2, 3], &[3, 1, 4]]);
            let (ptr, size) = buffer(meshes);
            assert_eq!(size, 16);
            let parts = ptr.cast::<[Object; 2]>().read_unaligned();
            assert_eq!(crate::com::com_call_release(meshes), 0);
            drop(owner);
            for (i, part) in parts.into_iter().enumerate() {
                let owner = Interface::adopt(part).unwrap();
                let data = Geometry::read(Mesh(part)).unwrap();
                assert_eq!(data.options, 0x110);
                let ids = data
                    .vertices
                    .chunks_exact(12)
                    .map(|b| f32::from_le_bytes(b[..4].try_into().unwrap()) as u32)
                    .collect::<Vec<_>>();
                if i == 0 {
                    assert_eq!(ids, [65536, 1, 2, 3]);
                    assert_eq!(data.faces, [[0, 1, 2], [2, 1, 3]]);
                    assert_eq!(data.attributes, [7, 7]);
                    assert_eq!(Mesh(part).attribute_table(2).unwrap(), [[7, 0, 2, 0, 4]]);
                } else {
                    assert_eq!(ids, [3, 1, 4]);
                    assert_eq!(data.faces, [[0, 1, 2]]);
                    assert_eq!(data.attributes, [11]);
                    assert_eq!(Mesh(part).attribute_table(1).unwrap(), [[11, 0, 1, 0, 3]]);
                }
                drop(owner);
            }
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn split_failure_preserves_outputs_and_releases_intermediate_interfaces() {
        unsafe {
            let mut device = TestDevice::new();
            let source = source(&mut device);
            let mut count = 99;
            let mut out = 1usize as Object;
            let mut invalid = ADJ;
            invalid[3] = UNUSED;
            let mut duplicate = ADJ;
            duplicate[0] = duplicate[1];
            for (max, adj, slot, expected) in [
                (0, ADJ.as_ptr(), 0, D3DERR_INVALIDCALL),
                (2, ADJ.as_ptr(), 0, D3DERR_INVALIDCALL),
                (4, null(), 0, D3DERR_INVALIDCALL),
                (4, invalid.as_ptr(), 0, D3DXERR_INVALIDDATA),
                (4, duplicate.as_ptr(), 0, D3DXERR_INVALIDDATA),
                (4, ADJ.as_ptr(), 11, E_FAIL),
                (4, ADJ.as_ptr(), 27, E_FAIL),
            ] {
                device.fail.set(slot);
                assert_eq!(
                    D3DXSplitMesh(
                        source.ptr(),
                        adj,
                        max,
                        0x110,
                        &mut count,
                        &mut out,
                        null_mut(),
                        null_mut(),
                        null_mut()
                    ),
                    expected
                );
                assert_eq!((count, out), (99, 1usize as Object));
                assert_eq!((device.refs(), device.live.get()), (2, 3));
            }
            device.fail.set(0);
            let overlap = &mut out as *mut Object;
            assert_eq!(
                D3DXSplitMesh(
                    source.ptr(),
                    ADJ.as_ptr(),
                    4,
                    0x110,
                    &mut count,
                    overlap,
                    overlap,
                    null_mut(),
                    null_mut()
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXSplitMesh(
                    source.ptr(),
                    ADJ.as_ptr(),
                    5,
                    0x111,
                    &mut count,
                    &mut out,
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(count, 1);
            let (ptr, size) = buffer(out);
            assert_eq!(size, 8);
            let mesh = Interface::adopt(ptr.cast::<Object>().read_unaligned()).unwrap();
            assert_eq!(Mesh(mesh.ptr()).get(5), Ok(5));
            assert_eq!(Mesh(mesh.ptr()).get(9), Ok(0x111));
            assert_eq!(crate::com::com_call_release(out), 0);
            drop((source, mesh));
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    unsafe fn tri(
        device: &mut TestDevice,
        decl: &[Element],
        data: &[f32],
        attribute: u32,
    ) -> Interface {
        let layout = Layout::read(decl.as_ptr()).unwrap();
        assert_eq!(data.len() * 4, layout.stride);
        let vertices = data
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>()
            .repeat(3);
        Geometry {
            layout,
            vertices,
            faces: vec![[0, 1, 2]],
            attributes: vec![attribute],
            options: 0x110,
        }
        .create(device.ptr(), 0x110)
        .unwrap()
    }

    fn lane(data: &[u8], slot: usize) -> f32 {
        f32::from_le_bytes(data[slot * 4..slot * 4 + 4].try_into().unwrap())
    }

    #[test]
    fn concatenate_promotes_semantics_preserves_tables_and_transforms_per_mesh() {
        unsafe {
            let mut device = TestDevice::new();
            let a = tri(
                &mut device,
                &[POS, NORMAL, TEX, END],
                &[1., 2., 3., 0., 1., 0., 0.25, 0.5],
                0,
            );
            let table = [42u32, 0, 1, 0, 3];
            Mesh(a.ptr()).request(28, table.as_ptr() as u64, 1).unwrap();
            let b = tri(
                &mut device,
                &[
                    POS,
                    Element {
                        elem_type: 2,
                        offset: 12,
                        ..TEX
                    },
                    Element {
                        elem_type: 4,
                        offset: 24,
                        usage: 10,
                        ..POS
                    },
                    END,
                ],
                &[4., 5., 6., 0.2, 0.3, 0.4, f32::from_bits(0xff112233)],
                9,
            );
            let mut input = [0u8; 17];
            let list = input.as_mut_ptr().add(1).cast::<[Object; 2]>();
            list.write_unaligned([a.ptr(), b.ptr()]);
            let mut matrices = [0u8; 129];
            let transforms = matrices.as_mut_ptr().add(1).cast::<[D3DXMATRIX; 2]>();
            let identity = D3DXMATRIX::identity();
            let mut world = identity;
            world.m[3] = [10., 1., -1., 1.];
            transforms.write_unaligned([world, identity]);
            let mut uv = identity;
            uv.m[0][0] = 2.;
            uv.m[1][1] = 3.;
            uv.m[3] = [0.5, 1., 0., 1.];
            let mut out = [0xccu8; 10];
            let slot = out.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(
                D3DXConcatenateMeshes(
                    list.cast(),
                    2,
                    0x111,
                    transforms.cast(),
                    [uv, identity].as_ptr(),
                    null(),
                    device.ptr(),
                    slot
                ),
                S_OK
            );
            assert_eq!((out[0], out[9]), (0xcc, 0xcc));
            let result = Interface::adopt(slot.read_unaligned()).unwrap();
            let merged = Geometry::read(Mesh(result.ptr())).unwrap();
            assert_eq!(merged.layout.stride, 40);
            assert_eq!(merged.options, 0x111);
            assert_eq!(merged.faces, [[0, 1, 2], [3, 4, 5]]);
            assert_eq!(merged.attributes, [42, 9]);
            assert_eq!(
                Mesh(result.ptr()).attribute_table(2).unwrap(),
                [[42, 0, 1, 0, 3], [9, 1, 1, 3, 3]]
            );
            for record in merged.vertices.chunks_exact(40).take(3) {
                assert_eq!(
                    std::array::from_fn(|i| lane(record, i)),
                    [11., 3., 2., 0., 1., 0., 1., 2.5, 0., 0.]
                );
            }
            for record in merged.vertices.chunks_exact(40).skip(3) {
                assert_eq!(
                    std::array::from_fn(|i| lane(record, i)),
                    [4., 5., 6., 0., 0., 0., 0.2, 0.3, 0.4]
                );
                assert_eq!(lane(record, 9).to_bits(), 0xff112233);
            }
            drop(result);
            assert_eq!(
                D3DXConcatenateMeshes(
                    list.cast(),
                    2,
                    0x110,
                    null(),
                    null(),
                    [POS, END].as_ptr(),
                    device.ptr(),
                    slot
                ),
                S_OK
            );
            let result = Interface::adopt(slot.read_unaligned()).unwrap();
            let merged = Geometry::read(Mesh(result.ptr())).unwrap();
            assert_eq!(merged.layout.stride, 12);
            assert_eq!(lane(&merged.vertices, 0), 1.);
            assert_eq!(lane(&merged.vertices, 9), 4.);
            drop((a, b, result));
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn normal_transform_uses_inverse_transpose_and_unsupported_calls_fail_before_publication() {
        unsafe {
            let mut device = TestDevice::new();
            let a = tri(
                &mut device,
                &[POS, NORMAL, END],
                &[1., 2., 3., 0., 1., 0.],
                1,
            );
            let sources = [a.ptr()];
            let mut matrix = D3DXMATRIX::identity();
            matrix.m[0][1] = 2.;
            let mut out = null_mut();
            assert_eq!(
                D3DXConcatenateMeshes(
                    sources.as_ptr(),
                    1,
                    0x110,
                    &matrix,
                    null(),
                    null(),
                    device.ptr(),
                    &mut out
                ),
                S_OK
            );
            let merged = Interface::adopt(out).unwrap();
            let transformed = Geometry::read(Mesh(merged.ptr())).unwrap();
            assert_eq!(
                std::array::from_fn(|i| lane(&transformed.vertices, i)),
                [1., 4., 3., -2., 1., 0.]
            );
            drop(merged);
            let pos_t = Element {
                usage: 9,
                elem_type: 3,
                ..POS
            };
            let b = tri(&mut device, &[pos_t, END], &[1., 2., 3., 1.], 1);
            let mut nan = matrix;
            nan.m[1][2] = f32::NAN;
            let invalid = [POS, POS, END];
            let singular = D3DXMATRIX::default();
            let mut out = 1usize as Object;
            for (source, matrix, decl, fail, hr) in [
                (
                    a.ptr(),
                    &nan as *const D3DXMATRIX,
                    null(),
                    0,
                    D3DERR_INVALIDCALL,
                ),
                (a.ptr(), &singular, null(), 0, D3DERR_INVALIDCALL),
                (b.ptr(), &matrix, null(), 0, D3DERR_INVALIDCALL),
                (a.ptr(), null(), invalid.as_ptr(), 0, D3DERR_INVALIDCALL),
                (a.ptr(), null(), null(), 26, E_FAIL),
            ] {
                device.fail.set(fail);
                assert_eq!(
                    D3DXConcatenateMeshes(
                        &source,
                        1,
                        0x110,
                        matrix,
                        null(),
                        decl,
                        device.ptr(),
                        &mut out
                    ),
                    hr
                );
                assert_eq!(out, 1usize as Object);
                assert_eq!((device.refs(), device.live.get()), (3, 6));
            }
            device.fail.set(0);
            drop((a, b));
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn split_permutations_preserve_vertex_identity_attributes_and_cut_neighbors() {
        let mut seed = 297u32;
        let mut ids: [u32; 16] = std::array::from_fn(|i| i as u32);
        for _ in 0..12 {
            for i in 0..16 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ids.swap(i, (seed >> 28) as usize);
            }
            let layout = unsafe { Layout::from_fvf(0x102).unwrap() };
            let mut vertices = Vec::new();
            for i in 0..16 {
                // Coincident positions with different UVs must not weld.
                for value in [0., 0., 0., i as f32, 1.] {
                    vertices.extend_from_slice(&value.to_le_bytes());
                }
            }
            let mut faces = Vec::new();
            for y in 0..3 {
                for x in 0..3 {
                    let i = 4 * y + x;
                    faces.extend([
                        [ids[i], ids[i + 1], ids[i + 4]],
                        [ids[i + 4], ids[i + 1], ids[i + 5]],
                    ]);
                }
            }
            let attrs = (0..faces.len() as u32).map(|i| (7 * i) % 5).collect();
            let source = Geometry {
                layout,
                vertices,
                faces,
                attributes: attrs,
                options: 0x111,
            };
            let adj = super::super::adjacency::by_index(16, &source.faces).unwrap();
            for max in 3..=16 {
                let mut cursor = 0usize;
                let mut lookup = [UNUSED; 16];
                for part in partition(&source, max).unwrap() {
                    assert_eq!(cursor, part.start);
                    assert!(part.end > part.start && part.vertices <= max);
                    let (sub, map) = part.gather(&source, 0x110, &mut lookup).unwrap();
                    assert_eq!(lookup, [UNUSED; 16]);
                    assert_eq!(map.len(), part.vertices);
                    let expected = source.faces[part.start..part.end]
                        .iter()
                        .flatten()
                        .copied()
                        .fold(Vec::new(), |mut ids, id| {
                            if !ids.contains(&id) {
                                ids.push(id);
                            }
                            ids
                        });
                    assert_eq!(map, expected);
                    for (i, &v) in map.iter().enumerate() {
                        let start = v as usize * 20;
                        assert_eq!(
                            sub.vertices[i * 20..i * 20 + 20],
                            source.vertices[start..start + 20]
                        );
                    }
                    let local = super::super::adjacency::by_index(map.len(), &sub.faces).unwrap();
                    for (i, &f) in sub.faces.iter().enumerate() {
                        let id = part.start + i;
                        assert_eq!(f.map(|v| map[v as usize]), source.faces[id]);
                        assert_eq!(sub.attributes[i], source.attributes[id]);
                        for e in 0..3 {
                            assert_eq!(part.neighbor(adj[id * 3 + e]), local[3 * i + e]);
                        }
                    }
                    cursor = part.end;
                }
                assert_eq!(cursor, source.faces.len());
            }
        }
    }

    #[test]
    fn repeated_corners_are_counted_once_per_part() {
        let mesh = Geometry {
            layout: unsafe { Layout::from_fvf(2).unwrap() },
            vertices: vec![0; 36],
            faces: vec![[0, 0, 0], [0, 1, 1], [2, 1, 2]],
            attributes: vec![11, 22, 33],
            options: 0x110,
        };
        assert_eq!(partition(&mesh, 1).err(), Some(D3DERR_INVALIDCALL));
        let parts = partition(&mesh, 2).unwrap();
        assert_eq!(parts.len(), 2);
        let mut lookup = [UNUSED; 3];
        let (first, map) = parts[0].gather(&mesh, 0x110, &mut lookup).unwrap();
        assert_eq!(map, [0, 1]);
        assert_eq!(first.faces, [[0, 0, 0], [0, 1, 1]]);
        let (second, map) = parts[1].gather(&mesh, 0x110, &mut lookup).unwrap();
        assert_eq!(map, [2, 1]);
        assert_eq!(second.faces, [[0, 1, 0]]);
        assert_eq!(second.attributes, [33]);
    }
}
