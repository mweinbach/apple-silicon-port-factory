// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/mesh.c (C) 2005 Henri Verbeet,
// 2006 Ivan Gyurdiev, 2009 David Adam, 2010 Tony Wasserka, 2011 Dylan Smith,
// 2011 Michael Mc Donnell and 2013 Christian Costa.
//! DirectX .x mesh readers. Assemble verified CPU data before invoking the
//! caller's device. Intermediate buffers and COM results are private until
//! every requested result is ready.

mod data;
mod material;
mod patch;
pub use patch::D3DXLoadPatchMeshFromXof;

use super::{
    adjacency, blob, checked_method, checked_range as check,
    image::D3DXERR_INVALIDDATA,
    math::{self, D3DXMATRIX as Matrix, D3DXVECTOR3 as Point},
    mesh::Layout,
    mesh_object::Interface,
    mesh_parts::Geometry,
    skin,
    surface_load::Name,
    xfile::{self, Node},
    D3DERR_INVALIDCALL,
};
use crate::com::Guid;
use crate::types::{E_FAIL, E_OUTOFMEMORY, HRESULT, S_OK};
use material::Material;
use std::{collections::HashMap, ffi::c_void, mem::size_of, ptr::null_mut, sync::Arc};

const LIMIT: usize = 64 << 20;
const XYZ: u32 = 2;
const NORMAL: u32 = 0x10;
const DIFFUSE: u32 = 0x40;
const TEX1: u32 = 0x100;

type Hr<T> = Result<T, HRESULT>;
type Object = *mut c_void;

fn checked_size(count: usize, unit: usize) -> Hr<usize> {
    count
        .checked_mul(unit)
        .filter(|&n| n <= LIMIT)
        .ok_or(E_OUTOFMEMORY)
}
fn storage<T>(count: usize) -> Hr<Vec<T>> {
    checked_size(count, size_of::<T>())?;
    skin::storage(count)
}
fn grow<T>(items: &mut Vec<T>, count: usize) -> Hr<()> {
    let len = items.len().checked_add(count).ok_or(E_OUTOFMEMORY)?;
    checked_size(len, size_of::<T>())?;
    items.try_reserve(count).map_err(|_| E_OUTOFMEMORY)
}
fn bytes(count: usize) -> Hr<Vec<u8>> {
    let mut data = storage(count)?;
    data.resize(count, 0);
    Ok(data)
}
fn put_u32(buf: &mut [u8], index: usize, value: u32) {
    buf[index..index + 4].copy_from_slice(&value.to_le_bytes());
}
fn put_u64(buf: &mut [u8], index: usize, value: u64) {
    buf[index..index + 8].copy_from_slice(&value.to_le_bytes());
}

unsafe fn copy_string(data: &[u8]) -> Hr<Vec<u8>> {
    let p = u64::from_le_bytes(data.get(..8).ok_or(E_FAIL)?.try_into().unwrap()) as *const u8;
    let mut text = Vec::new();
    while text.len() < 32768 {
        let current = p.wrapping_add(text.len());
        let n = (4096 - (current as usize & 4095)).min(32768 - text.len());
        check(current, n, false)?;
        let page = std::slice::from_raw_parts(current, n);
        if let Some(end) = page.iter().position(|&b| b == 0) {
            grow(&mut text, end + 1)?;
            text.extend_from_slice(&page[..=end]);
            return Ok(text);
        }
        grow(&mut text, n)?;
        text.extend_from_slice(page);
    }
    Err(E_FAIL)
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self(data)
    }
    fn take(&mut self, count: usize) -> Hr<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(count).ok_or(E_FAIL)?;
        self.0 = rest;
        Ok(bytes)
    }
    fn u32(&mut self) -> Hr<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn count(&mut self, minimum: usize) -> Hr<usize> {
        let n = self.u32()? as usize;
        if n > self.0.len() / minimum {
            return Err(E_FAIL);
        }
        Ok(n)
    }
    fn float(&mut self) -> Hr<f32> {
        let x = f32::from_bits(self.u32()?);
        x.is_finite().then_some(x).ok_or(E_FAIL)
    }
    fn floats<const N: usize>(&mut self) -> Hr<[f32; N]> {
        let mut value = [0.0; N];
        for x in &mut value {
            *x = self.float()?
        }
        Ok(value)
    }
    fn point(&mut self) -> Hr<Point> {
        let [x, y, z] = self.floats()?;
        Ok(Point { x, y, z })
    }
    fn finish(self) -> Hr<()> {
        self.0.is_empty().then_some(()).ok_or(E_FAIL)
    }
}

pub(super) fn mesh_child(kind: &Guid) -> bool {
    [
        xfile::MESH_NORMALS,
        xfile::MESH_MATERIAL_LIST,
        xfile::MESH_TEXTURE_COORDS,
        xfile::MESH_VERTEX_COLORS,
        xfile::XSKIN_MESH_HEADER,
        xfile::SKIN_WEIGHTS,
    ]
    .contains(kind)
}

// Packed polygon counts and a separate index stream keep the number
// of allocations independent of the number of faces.
struct Polygons {
    counts: Vec<u32>,
    indices: Vec<u32>,
}
impl Polygons {
    fn parse(reader: &mut Reader<'_>, vertices: usize) -> Hr<Self> {
        let n = reader.count(16)?;
        let mut counts = storage(n)?;
        let mut indices = storage(reader.0.len() / 4 - n)?;
        for _ in 0..n {
            let count = reader.count(4)?;
            if count < 3 {
                return Err(E_FAIL);
            }
            counts.push(count as u32);
            for _ in 0..count {
                let index = reader.u32()?;
                if index as usize >= vertices {
                    return Err(E_FAIL);
                }
                indices.push(index);
            }
        }
        Ok(Self { counts, indices })
    }
}

#[derive(Default, Clone, Copy)]
struct Vertex {
    point: Point,
    normal: Point,
    uv: [f32; 2],
    color: u32,
    source: u32,
}

impl Vertex {
    fn write(&self, buf: &mut [u8], fvf: u32) {
        let mut cursor = 0;
        let mut emit = |x| {
            put_u32(buf, cursor, x);
            cursor += 4;
        };
        for f in [self.point.x, self.point.y, self.point.z] {
            emit(f.to_bits());
        }
        if fvf & NORMAL != 0 {
            for f in [self.normal.x, self.normal.y, self.normal.z] {
                emit(f.to_bits());
            }
        }
        if fvf & DIFFUSE != 0 {
            emit(self.color)
        }
        if fvf & TEX1 != 0 {
            for f in self.uv {
                emit(f.to_bits())
            }
        }
        debug_assert_eq!(cursor, buf.len());
    }
}

struct Piece {
    vertices: Vec<Vertex>,
    polygons: Polygons,
    fvf: u32,
    materials: Vec<Material>,
    attributes: Vec<u32>,
    source_count: usize,
}

impl Piece {
    unsafe fn parse(mesh: &Node) -> Hr<Self> {
        if mesh.kind != xfile::MESH || mesh.data.len() > LIMIT {
            return Err(E_FAIL);
        }
        Self::parse_geometry(&mesh.data, &mesh.children)
    }

    unsafe fn parse_geometry(data: &[u8], children: &[Arc<Node>]) -> Hr<Self> {
        let mut r = Reader::new(data);
        let source_count = r.count(12)?;
        let mut vertices = storage(source_count)?;
        for i in 0..source_count {
            vertices.push(Vertex {
                point: r.point()?,
                source: i as u32,
                ..Vertex::default()
            });
        }
        let polygons = Polygons::parse(&mut r, source_count)?;
        r.finish()?;
        let mut piece = Self {
            vertices,
            polygons,
            fvf: XYZ,
            materials: vec![],
            attributes: vec![],
            source_count,
        };
        // Per Wine the final occurrence of a complete attribute template
        // supersedes earlier values. Apply UVs and colors before splitting
        // shared vertices so all references retain the original attributes.
        let last = |kind| children.iter().rev().find(|node| node.kind == kind);
        if let Some(uv) = last(xfile::MESH_TEXTURE_COORDS) {
            piece.texcoords(&uv.data)?;
        }
        if let Some(colors) = last(xfile::MESH_VERTEX_COLORS) {
            piece.colors(&colors.data)?;
        }
        if let Some(normals) = last(xfile::MESH_NORMALS) {
            piece.normals(&normals.data)?;
        }
        if let Some(list) = last(xfile::MESH_MATERIAL_LIST) {
            piece.materials(list)?;
        }
        Ok(piece)
    }

    fn texcoords(&mut self, data: &[u8]) -> Hr<()> {
        let mut r = Reader::new(data);
        if r.count(8)? != self.source_count {
            return Err(E_FAIL);
        }
        for v in &mut self.vertices {
            v.uv = r.floats()?;
        }
        self.fvf |= TEX1;
        r.finish()
    }

    fn colors(&mut self, data: &[u8]) -> Hr<()> {
        let mut r = Reader::new(data);
        let count = r.count(20)?;
        for v in &mut self.vertices {
            v.color = 0x00ff_ffff;
        }
        for _ in 0..count {
            let v = self.vertices.get_mut(r.u32()? as usize).ok_or(E_FAIL)?;
            let [red, green, blue, alpha] = r
                .floats::<4>()?
                .map(|v| (v.clamp(0., 1.) * 255.0 + 0.5) as u8);
            v.color = u32::from_le_bytes([blue, green, red, alpha]);
        }
        self.fvf |= DIFFUSE;
        r.finish()
    }

    fn normals(&mut self, data: &[u8]) -> Hr<()> {
        let mut r = Reader::new(data);
        let count = r.count(12)?;
        let mut normals = storage(count)?;
        for _ in 0..count {
            normals.push(math::vec3_normalize_val(r.point()?));
        }
        let mapping = Polygons::parse(&mut r, count)?;
        r.finish()?;
        if mapping.counts != self.polygons.counts {
            return Err(E_FAIL);
        }
        // A position may have several normals across a hard edge. Compare
        // normalized components by value, including equality of signed zero.
        let mut assigned = bytes(self.source_count)?;
        let mut splits = HashMap::new();
        for (index, normal) in self.polygons.indices.iter_mut().zip(mapping.indices) {
            let n = normals[normal as usize];
            let src = *index as usize;
            if assigned[src] == 0 {
                self.vertices[src].normal = n;
                assigned[src] = 1;
            } else if self.vertices[src].normal != n {
                let key = (
                    *index,
                    [n.x, n.y, n.z].map(|x| if x == 0. { 0 } else { x.to_bits() }),
                );
                if let Some(&existing) = splits.get(&key) {
                    *index = existing;
                } else {
                    grow(&mut self.vertices, 1)?;
                    splits.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                    *index = self.vertices.len() as u32;
                    self.vertices.push(Vertex {
                        normal: n,
                        ..self.vertices[src]
                    });
                    splits.insert(key, *index);
                }
            }
        }
        self.fvf |= NORMAL;
        Ok(())
    }

    unsafe fn materials(&mut self, node: &Node) -> Hr<()> {
        let mut r = Reader::new(&node.data);
        let count = r.u32()? as usize;
        if count == 0 {
            return Ok(());
        }
        if count > node.children.len() || r.count(4)? != self.polygons.counts.len() {
            return Err(E_FAIL);
        }
        self.attributes = storage(self.polygons.counts.len())?;
        for _ in &self.polygons.counts {
            let attr = r.u32()?;
            if attr as usize >= count {
                return Err(E_FAIL);
            }
            self.attributes.push(attr);
        }
        r.finish()?;
        self.materials = storage(count)?;
        let mut names = 0usize;
        for child in &node.children {
            if child.kind == xfile::MATERIAL {
                if self.materials.len() >= count {
                    return Err(E_FAIL);
                }
                let value = Material::parse(child)?;
                names += value.name_bytes();
                if names > LIMIT {
                    return Err(E_OUTOFMEMORY);
                }
                self.materials.push(value);
            }
        }
        if self.materials.len() != count {
            return Err(E_FAIL);
        }
        Ok(())
    }
}

impl Piece {
    unsafe fn skin(&self, node: &Node) -> Hr<Interface> {
        let mut header = None;
        let mut bones = Vec::new();
        for child in &node.children {
            if child.kind == xfile::XSKIN_MESH_HEADER {
                if header.is_some() {
                    return Err(E_FAIL);
                }
                let word = child.data.get(4..6).ok_or(E_FAIL)?;
                let count = u16::from_le_bytes(word.try_into().unwrap()) as usize;
                header = Some(count);
                bones = storage(count)?;
            } else if child.kind == xfile::SKIN_WEIGHTS {
                if bones.len() >= header.unwrap_or(0) {
                    return Err(E_FAIL);
                }
                bones.push(child);
            }
        }
        if bones.len() != header.unwrap_or(0) {
            return Err(E_FAIL);
        }
        let mut raw = null_mut();
        let hr = skin::D3DXCreateSkinInfoFVF(
            self.source_count as u32,
            self.fvf,
            bones.len() as u32,
            &mut raw,
        );
        if hr < 0 {
            return Err(hr);
        }
        let result = Interface::adopt(raw)?;
        let mut names = 0usize;
        for (i, bone) in bones.into_iter().enumerate() {
            let mut r = Reader::new(&bone.data);
            let name = copy_string(r.take(8)?)?;
            names += name.len();
            if names > LIMIT {
                return Err(E_OUTOFMEMORY);
            }
            let count = r.count(8)?;
            let indices = r.take(count * 4)?;
            let weights = r.take(count * 4)?;
            let offset = r.take(64)?;
            r.finish()?;
            if indices
                .chunks_exact(4)
                .any(|v| u32::from_le_bytes(v.try_into().unwrap()) as usize >= self.source_count)
                || weights
                    .chunks_exact(4)
                    .chain(offset.chunks_exact(4))
                    .any(|v| !f32::from_le_bytes(v.try_into().unwrap()).is_finite())
            {
                return Err(E_FAIL);
            }
            result.request(14, [i as u64, name.as_ptr() as u64])?;
            result.request(
                3,
                [
                    i as u64,
                    count as u64,
                    indices.as_ptr() as u64,
                    weights.as_ptr() as u64,
                ],
            )?;
            result.request(16, [i as u64, offset.as_ptr() as u64])?;
        }
        // A hard normal seam has created more vertices than the
        // original skin. Apply the identical new-to-old vertex map.
        if self.vertices.len() != self.source_count {
            let mut remap = storage(self.vertices.len())?;
            remap.extend(self.vertices.iter().map(|v| v.source));
            result.request(19, [remap.len() as u64, remap.as_ptr() as u64])?;
        }
        Ok(result)
    }

    fn triangles(&self) -> Hr<Vec<(u32, usize, [u32; 3])>> {
        let size = self.polygons.indices.len() - self.polygons.counts.len() * 2;
        let mut result = storage(size)?;
        let mut corners = self.polygons.indices.as_slice();
        for (i, &n) in self.polygons.counts.iter().enumerate() {
            let (polygon, tail) = corners.split_at(n as usize);
            corners = tail;
            let attr = self.attributes.get(i).copied().unwrap_or(0);
            for edge in polygon[1..].windows(2) {
                result.push((attr, result.len(), [polygon[0], edge[0], edge[1]]));
            }
        }
        // D3DXMESHOPT_ATTRSORT | IGNOREVERTS | DONOTSPLIT.
        if !self.attributes.is_empty() {
            result.sort_unstable_by_key(|&(attr, order, _)| (attr, order));
        }
        Ok(result)
    }
}

#[derive(Default)]
struct Model {
    fvf: u32,
    vertices: Vec<Vertex>,
    faces: Vec<[u32; 3]>,
    attributes: Vec<u32>,
    materials: Vec<Material>,
    names: usize,
    adjacency: Vec<u32>,
}

fn transform(point: Point, matrix: &Matrix) -> Hr<Point> {
    let mut out = Point::default();
    unsafe {
        math::vec3_transform_coord(&mut out, &point, matrix);
    }
    if ![out.x, out.y, out.z].into_iter().all(f32::is_finite) {
        return Err(E_FAIL);
    }
    Ok(out)
}

impl Model {
    fn add(&mut self, mut piece: Piece, matrix: &Matrix, adjacent: bool) -> Hr<()> {
        if piece.vertices.is_empty() {
            return Ok(());
        }
        let tris = piece.triangles()?;
        if tris.is_empty() {
            return Err(D3DERR_INVALIDCALL);
        }
        let vertex_base = self.vertices.len() as u32;
        let face_base = self.faces.len() as u32;
        let material_base = self.materials.len() as u32;
        grow(&mut self.vertices, piece.vertices.len())?;
        grow(&mut self.faces, tris.len())?;
        grow(&mut self.attributes, tris.len())?;
        grow(&mut self.materials, piece.materials.len())?;
        self.names += piece
            .materials
            .iter()
            .map(Material::name_bytes)
            .sum::<usize>();
        if self.names > LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        if adjacent {
            let mut points = storage(piece.vertices.len())?;
            points.extend(piece.vertices.iter().map(|v| v.point));
            let mut faces = storage(tris.len())?;
            faces.extend(tris.iter().map(|t| t.2));
            let links = adjacency::adjacency(&points, &faces, 0.)?;
            grow(&mut self.adjacency, links.len())?;
            self.adjacency.extend(links.into_iter().map(|face| {
                if face == u32::MAX {
                    face
                } else {
                    face + face_base
                }
            }));
        }
        if *matrix != Matrix::identity() {
            for vertex in &mut piece.vertices {
                vertex.point = transform(vertex.point, matrix)?;
                if piece.fvf & NORMAL != 0 {
                    // D3DXLoadMeshFromX applies the frame transform to
                    // stored normals using the same operation as positions.
                    vertex.normal = transform(vertex.normal, matrix)?;
                }
            }
        }
        self.fvf |= piece.fvf;
        self.vertices.append(&mut piece.vertices);
        let has_materials = !piece.materials.is_empty();
        self.materials.append(&mut piece.materials);
        for (material, _, tri) in tris {
            // Rebase by actual vertex counts. The corner count differs
            // for indexed meshes and cannot serve as a vertex offset.
            self.faces.push(tri.map(|index| vertex_base + index));
            self.attributes.push(if has_materials {
                material_base + material
            } else {
                0
            });
        }
        Ok(())
    }

    unsafe fn walk(
        &mut self,
        nodes: &[Arc<Node>],
        mut transform: Matrix,
        depth: usize,
        adjacent: bool,
    ) -> Hr<()> {
        if depth > 64 {
            return Err(E_FAIL);
        }
        for node in nodes {
            if node.kind == xfile::MESH {
                self.add(Piece::parse(node)?, &transform, adjacent)?;
            } else if node.kind == xfile::FRAME {
                self.walk(&node.children, transform, depth + 1, adjacent)?;
            } else if depth != 0 && node.kind == xfile::FRAME_TRANSFORM_MATRIX {
                let mut r = Reader::new(&node.data);
                let mut matrix = Matrix::default();
                for row in &mut matrix.m {
                    *row = r.floats()?
                }
                r.finish()?;
                transform = math::mat_mul_val(&transform, &matrix);
                if transform.m.iter().flatten().any(|x| !x.is_finite()) {
                    return Err(E_FAIL);
                }
            }
        }
        Ok(())
    }

    unsafe fn publish(
        self,
        options: u32,
        device: Object,
        out: Outputs,
        skin: Option<Interface>,
    ) -> Hr<()> {
        let layout = Layout::from_fvf(self.fvf)?;
        let mut vertices = bytes(checked_size(self.vertices.len(), layout.stride)?)?;
        for (v, dst) in self
            .vertices
            .iter()
            .zip(vertices.chunks_exact_mut(layout.stride))
        {
            v.write(dst, self.fvf);
        }
        let geometry = Geometry {
            layout,
            vertices,
            faces: self.faces,
            attributes: self.attributes,
            options,
        };
        let materials = if !out.materials.is_null() && !self.materials.is_empty() {
            Some(material::materials(&self.materials)?)
        } else {
            None
        };
        let effects = if !out.effects.is_null() && !self.materials.is_empty() {
            Some(material::effects(&self.materials)?)
        } else {
            None
        };
        let adjacency = if !out.adjacency.is_null() {
            let mut data = storage(checked_size(self.adjacency.len(), 4)?)?;
            for &index in &self.adjacency {
                data.extend_from_slice(&index.to_le_bytes());
            }
            Some(data)
        } else {
            None
        };
        let mesh = geometry.create(device, options)?;
        // The device has run foreign code. Check the outputs again before
        // handing off a single reference or writing a pointer to the guest.
        out.validate()?;
        for (ptr, data) in [
            (out.adjacency, adjacency),
            (out.materials, materials),
            (out.effects, effects),
        ] {
            if !ptr.is_null() {
                ptr.write_unaligned(data.map(blob::new).unwrap_or(null_mut()));
            }
        }
        if !out.count.is_null() {
            out.count.write_unaligned(self.materials.len() as u32);
        }
        if !out.skin.is_null() {
            out.skin
                .write_unaligned(skin.map(Interface::into_raw).unwrap_or(null_mut()));
        }
        out.mesh.write_unaligned(mesh.into_raw());
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Outputs {
    adjacency: *mut Object,
    materials: *mut Object,
    effects: *mut Object,
    count: *mut u32,
    skin: *mut Object,
    mesh: *mut Object,
}
impl Outputs {
    fn validate(self) -> Hr<()> {
        check(self.mesh, 1, true)?;
        let ranges = [
            (self.adjacency as usize, 8usize),
            (self.materials as usize, 8),
            (self.effects as usize, 8),
            (self.count as usize, 4),
            (self.skin as usize, 8),
            (self.mesh as usize, 8),
        ];
        for (i, &(ptr, len)) in ranges.iter().enumerate() {
            if ptr == 0 {
                continue;
            }
            check(ptr as *const u8, len, true)?;
            if ranges[..i].iter().any(|&(before, n)| {
                before != 0 && before < ptr.saturating_add(len) && ptr < before.saturating_add(n)
            }) {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        Ok(())
    }

    unsafe fn single(self, node: &Node, options: u32, device: Object) -> Hr<()> {
        self.validate()?;
        check(device.cast::<usize>(), 1, false)?;
        let piece = Piece::parse(node)?;
        if piece.source_count == 0 {
            // Wine accepts a well-formed empty mesh in a frame. There is
            // no ID3DXMesh to allocate and the frame has no container.
            for p in [
                self.mesh,
                self.adjacency,
                self.materials,
                self.effects,
                self.skin,
            ] {
                if !p.is_null() {
                    p.write_unaligned(null_mut());
                }
            }
            if !self.count.is_null() {
                self.count.write_unaligned(0);
            }
            return Ok(());
        }
        let skin = if self.skin.is_null() {
            None
        } else {
            Some(piece.skin(node)?)
        };
        let mut model = Model::default();
        model.add(piece, &Matrix::identity(), !self.adjacency.is_null())?;
        model.publish(options, device, self, skin)
    }
}

pub(super) unsafe fn from_node(
    node: &Node,
    options: u32,
    device: Object,
    adjacency: *mut Object,
    materials: *mut Object,
    effects: *mut Object,
    material_count: *mut u32,
    skin: *mut Object,
    mesh: *mut Object,
) -> HRESULT {
    Outputs {
        adjacency,
        materials,
        effects,
        count: material_count,
        skin,
        mesh,
    }
    .single(node, options, device)
    .err()
    .unwrap_or(S_OK)
}

enum Source {
    Memory(*const c_void, u32),
    Path(Name),
    Resource(Object, *const u8, *const u8),
    Data(Object),
}

unsafe fn load(source: Source, options: u32, device: Object, out: Outputs) -> Hr<()> {
    out.validate()?;
    check(device.cast::<usize>(), 1, false)?;
    let owned;
    let bytes = match source {
        Source::Data(raw) => {
            let mut snapshot = data::Snapshot::new();
            let node = snapshot.mesh(raw)?;
            return out.single(&node, options, device);
        }
        Source::Memory(raw, n) => {
            if n == 0 || raw.is_null() {
                return Err(D3DERR_INVALIDCALL);
            }
            let len = checked_size(n as usize, 1)?;
            let p = raw.cast::<u8>();
            check(p, len, false)?;
            std::slice::from_raw_parts(p, len)
        }
        Source::Path(name) => {
            owned = name.file_limited(LIMIT)?;
            owned.as_slice()
        }
        Source::Resource(module, name, ty) => {
            if ty.is_null() {
                return Err(D3DXERR_INVALIDDATA);
            }
            owned = Name::Ansi(name).resource_types_limited(module, &[ty as usize], LIMIT)?;
            owned.as_slice()
        }
    };
    if bytes.is_empty() || bytes.len() > LIMIT {
        return Err(D3DXERR_INVALIDDATA);
    }
    let document = xfile::mesh_document(bytes)?;
    let mut model = Model::default();
    model.walk(&document, Matrix::identity(), 0, !out.adjacency.is_null())?;
    if model.faces.is_empty() {
        return Err(E_FAIL);
    }
    if model.materials.is_empty() {
        model.materials.push(Material::gray());
    }
    model.publish(options, device, out, None)
}

pub unsafe extern "win64" fn D3DXLoadMeshFromXInMemory(
    data: *const c_void,
    size: u32,
    options: u32,
    device: Object,
    adjacency: *mut Object,
    materials: *mut Object,
    effects: *mut Object,
    count: *mut u32,
    mesh: *mut Object,
) -> HRESULT {
    load(
        Source::Memory(data, size),
        options,
        device,
        Outputs {
            adjacency,
            materials,
            effects,
            count,
            skin: null_mut(),
            mesh,
        },
    )
    .err()
    .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DXLoadMeshFromXA(
    filename: *const u8,
    options: u32,
    device: Object,
    adjacency: *mut Object,
    materials: *mut Object,
    effects: *mut Object,
    count: *mut u32,
    mesh: *mut Object,
) -> HRESULT {
    load(
        Source::Path(Name::Ansi(filename)),
        options,
        device,
        Outputs {
            adjacency,
            materials,
            effects,
            count,
            skin: null_mut(),
            mesh,
        },
    )
    .err()
    .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DXLoadMeshFromXW(
    filename: *const u16,
    options: u32,
    device: Object,
    adjacency: *mut Object,
    materials: *mut Object,
    effects: *mut Object,
    count: *mut u32,
    mesh: *mut Object,
) -> HRESULT {
    load(
        Source::Path(Name::Wide(filename)),
        options,
        device,
        Outputs {
            adjacency,
            materials,
            effects,
            count,
            skin: null_mut(),
            mesh,
        },
    )
    .err()
    .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DXLoadMeshFromXResource(
    module: Object,
    name: *const u8,
    ty: *const u8,
    options: u32,
    device: Object,
    adjacency: *mut Object,
    materials: *mut Object,
    effects: *mut Object,
    count: *mut u32,
    mesh: *mut Object,
) -> HRESULT {
    load(
        Source::Resource(module, name, ty),
        options,
        device,
        Outputs {
            adjacency,
            materials,
            effects,
            count,
            skin: null_mut(),
            mesh,
        },
    )
    .err()
    .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DXLoadMeshFromXof(
    data: Object,
    options: u32,
    device: Object,
    adjacency: *mut Object,
    materials: *mut Object,
    effects: *mut Object,
    count: *mut u32,
    mesh: *mut Object,
) -> HRESULT {
    D3DXLoadSkinMeshFromXof(
        data,
        options,
        device,
        adjacency,
        materials,
        effects,
        count,
        null_mut(),
        mesh,
    )
}

pub unsafe extern "win64" fn D3DXLoadSkinMeshFromXof(
    data: Object,
    options: u32,
    device: Object,
    adjacency: *mut Object,
    materials: *mut Object,
    effects: *mut Object,
    count: *mut u32,
    skin: *mut Object,
    mesh: *mut Object,
) -> HRESULT {
    load(
        Source::Data(data),
        options,
        device,
        Outputs {
            adjacency,
            materials,
            effects,
            count,
            skin,
            mesh,
        },
    )
    .err()
    .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::{mesh_cpu::Mesh, mesh_object::tests::TestDevice};
    use super::*;
    use crate::com::com_call_slot_raw;
    use std::ptr::null;

    const TRIANGLE: &[u8] = b"xof 0303txt 0032 Mesh { 3;0;0;0;,1;0;0;,0;1;0;; 1;3;0,1,2;; }";
    const FRAMES: &[u8] = br#"xof 0303txt 0032
        Frame {
            Mesh { 4;0;0;0;,1;0;0;,1;1;0;,0;1;0;; 1;4;0,1,2,3;; }
            FrameTransformMatrix {1,0,0,0, 0,1,0,0, 0,0,1,0, 3,4,5,1;;}
            Frame {
                Mesh { 3;2;3;4;,7;0;0;,0;2;0;; 1;3;0,1,2;; }
            }
        }"#;
    const SEAM: &[u8] = br#"xof 0303txt 0032
        Mesh Shape {
            4; 0;0;0;, 1;0;0;, 1;1;0;, 0;1;0;;
            2; 3;0,1,2;, 3;0,2,3;;
            MeshNormals {2;0;0;2;,0;1;0;;2;3;0,0,0;,3;1,1,1;;}
            MeshTextureCoords {4; 0;0;, 1;0;, 1;1;, 0;1;; }
            MeshVertexColors {1; 2;1;0.25;0;0.5;;; }
            MeshMaterialList {
                2;2;1,0;;
                Material {1;0;0;1;;4;1;1;1;;0;0;0;; TextureFilename { "fabric.png"; } }
                Material {0;1;0;1;;2;0;0;0;;0;0;0;; }
            }
            XSkinMeshHeader { 1;1;1; }
            SkinWeights { "Root"; 2;0,2;1,0.75; 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1;; }
        }"#;

    unsafe fn payload<'a>(buffer: &'a Interface) -> &'a [u8] {
        let ptr = com_call_slot_raw(buffer.ptr(), 3, &[]).unwrap() as *const u8;
        let len = com_call_slot_raw(buffer.ptr(), 4, &[]).unwrap() as u32;
        std::slice::from_raw_parts(ptr, len as usize)
    }
    fn u32_at(buf: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap())
    }
    fn interior(buf: &[u8], offset: usize) -> usize {
        let p = u64::from_le_bytes(buf[offset..offset + 8].try_into().unwrap()) as usize;
        assert!((buf.as_ptr() as usize..buf.as_ptr() as usize + buf.len()).contains(&p));
        p - buf.as_ptr() as usize
    }

    #[test]
    fn frames_accumulate_in_order_and_preserve_adjacency_boundaries() {
        unsafe {
            let mut device = TestDevice::new();
            let mut storage = [0xa5u8; 18];
            let mesh = storage.as_mut_ptr().add(1).cast::<Object>();
            let adj = storage.as_mut_ptr().add(9).cast::<Object>();
            let mut count = 0;
            assert_eq!(
                D3DXLoadMeshFromXInMemory(
                    FRAMES.as_ptr().cast(),
                    FRAMES.len() as u32,
                    0x220,
                    device.ptr(),
                    adj,
                    null_mut(),
                    null_mut(),
                    &mut count,
                    mesh
                ),
                S_OK
            );
            assert_eq!([storage[0], storage[17]], [0xa5; 2]);
            let mesh = Interface::adopt(mesh.read_unaligned()).unwrap();
            let adj = Interface::adopt(adj.read_unaligned()).unwrap();
            let g = Geometry::read(Mesh(mesh.ptr())).unwrap();
            assert_eq!(count, 1);
            assert_eq!(g.layout.fvf, XYZ);
            assert_eq!(g.faces, [[0, 1, 2], [0, 2, 3], [4, 5, 6]]);
            assert_eq!(
                &g.vertices[48..60],
                &[5f32, 7., 9.].map(f32::to_le_bytes).concat()
            );
            let links: Vec<u32> = payload(&adj)
                .chunks_exact(4)
                .map(|x| u32::from_le_bytes(x.try_into().unwrap()))
                .collect();
            let b = u32::MAX;
            assert_eq!(links, [b, b, 1, 0, b, b, b, b, b]);
            drop((mesh, adj));
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    #[test]
    fn direct_data_mesh_owns_material_strings_effects_and_remapped_bones() {
        unsafe {
            let mut device = TestDevice::new();
            let node = xfile::mesh_document(SEAM).unwrap().remove(0);
            let data = Interface::adopt(xfile::data_for_node(&node).unwrap()).unwrap();
            drop(node);
            let [mut mesh, mut materials, mut effects, mut skin] = [null_mut(); 4];
            let mut count = 0;
            assert_eq!(
                D3DXLoadSkinMeshFromXof(
                    data.ptr(),
                    0x221,
                    device.ptr(),
                    null_mut(),
                    &mut materials,
                    &mut effects,
                    &mut count,
                    &mut skin,
                    &mut mesh
                ),
                S_OK
            );
            assert_eq!(count, 2);
            drop(data);
            let mesh = Interface::adopt(mesh).unwrap();
            let materials = Interface::adopt(materials).unwrap();
            let effects = Interface::adopt(effects).unwrap();
            let skin = Interface::adopt(skin).unwrap();
            let g = Geometry::read(Mesh(mesh.ptr())).unwrap();
            assert_eq!(g.layout.fvf, XYZ | NORMAL | DIFFUSE | TEX1);
            assert_eq!(g.vertices.len(), 6 * 36);
            assert_eq!(g.attributes, [0, 1]);
            assert_eq!(g.faces, [[4, 5, 3], [0, 1, 2]]);
            assert_eq!(u32_at(&g.vertices, 20), 1f32.to_bits());
            assert_eq!(u32_at(&g.vertices, 36 * 4 + 16), 1f32.to_bits());
            for i in [2, 5] {
                assert_eq!(u32_at(&g.vertices, 36 * i + 24), 0x80ff_4000);
                assert_eq!(u32_at(&g.vertices, 36 * i + 28), 1f32.to_bits());
            }
            let m = payload(&materials);
            assert_eq!(u32_at(m, 64), 4f32.to_bits());
            assert_eq!(u32_at(m, 80 + 4), 1f32.to_bits());
            assert_eq!(interior(m, 72), 160);
            assert_eq!(&m[160..], b"fabric.png\0");
            let e = payload(&effects);
            assert_eq!((u32_at(e, 8), u32_at(e, 24 + 8)), (6, 5));
            let texture = interior(e, 16) + 5 * 24;
            assert_eq!(u32_at(e, texture + 8), 1);
            let key = interior(e, texture);
            assert_eq!(&e[key..key + 14], b"Texture0@Name\0");
            let value = interior(e, texture + 16);
            assert_eq!(&e[value..value + 11], b"fabric.png\0");
            assert_eq!(com_call_slot_raw(skin.ptr(), 9, &[]).unwrap() as u32, 1);
            assert_eq!(com_call_slot_raw(skin.ptr(), 5, &[0]).unwrap() as u32, 4);
            let mut indices = [0u32; 4];
            let mut weights = [0f32; 4];
            skin.request(
                6,
                [0, indices.as_mut_ptr() as u64, weights.as_mut_ptr() as u64],
            )
            .unwrap();
            assert_eq!(indices, [0, 4, 2, 5]);
            assert_eq!(weights, [1., 1., 0.75, 0.75]);
            drop((mesh, materials, effects, skin));
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    #[test]
    fn xmesh_rejects_short_streams_bad_pointers_overlaps_and_device_failures() {
        unsafe {
            let mut device = TestDevice::new();
            let ptr = device.ptr();
            let mut out = 1usize as Object;
            let mut count = 0xdead_beef;
            let src = TRIANGLE.as_ptr().cast();
            let n = TRIANGLE.len() as u32;
            let load = |p, size, slot| {
                D3DXLoadMeshFromXInMemory(
                    p,
                    size,
                    0x220,
                    ptr,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    slot,
                )
            };
            for (p, size) in [(src, 0), (null(), n), (1usize as *const c_void, n)] {
                assert_eq!(load(p, size, &mut out), D3DERR_INVALIDCALL);
            }
            assert_eq!(load(src, n, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(load(src, n, 1usize as *mut Object), D3DERR_INVALIDCALL);
            assert_eq!(load(src, u32::MAX, &mut out), E_OUTOFMEMORY);
            assert_eq!(
                D3DXLoadMeshFromXInMemory(
                    src,
                    n,
                    0x220,
                    ptr,
                    &mut out,
                    null_mut(),
                    null_mut(),
                    &mut count,
                    &mut out
                ),
                D3DERR_INVALIDCALL
            );
            for len in 1..n {
                assert!(load(src, len, &mut out) < 0, "{len}");
            }
            assert_eq!(
                D3DXLoadMeshFromXof(
                    1usize as Object,
                    0x220,
                    ptr,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut count,
                    &mut out
                ),
                D3DERR_INVALIDCALL
            );
            for slot in [26, 27, 86] {
                device.fail.set(slot);
                assert_eq!(
                    D3DXLoadMeshFromXInMemory(
                        src,
                        n,
                        0x220,
                        ptr,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        &mut count,
                        &mut out
                    ),
                    E_FAIL
                );
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
            assert_eq!(out as usize, 1);
            assert_eq!(count, 0xdead_beef);
        }
    }

    #[test]
    fn xmesh_typed_registration() {
        let memory: unsafe extern "win64" fn(
            *const c_void,
            u32,
            u32,
            Object,
            *mut Object,
            *mut Object,
            *mut Object,
            *mut u32,
            *mut Object,
        ) -> HRESULT = D3DXLoadMeshFromXInMemory;
        let resource: unsafe extern "win64" fn(
            Object,
            *const u8,
            *const u8,
            u32,
            Object,
            *mut Object,
            *mut Object,
            *mut Object,
            *mut u32,
            *mut Object,
        ) -> HRESULT = D3DXLoadMeshFromXResource;
        for version in [24, 36, 43] {
            let lib = format!("d3dx9_{version}.dll");
            for (name, entry) in [
                ("D3DXLoadMeshFromXInMemory", memory as *const ()),
                ("D3DXLoadMeshFromXA", D3DXLoadMeshFromXA as *const ()),
                ("D3DXLoadMeshFromXW", D3DXLoadMeshFromXW as *const ()),
                ("D3DXLoadMeshFromXResource", resource as *const ()),
                ("D3DXLoadMeshFromXof", D3DXLoadMeshFromXof as *const ()),
                (
                    "D3DXLoadSkinMeshFromXof",
                    D3DXLoadSkinMeshFromXof as *const (),
                ),
            ] {
                assert_eq!(crate::lookup(&lib, name), Some(entry), "{name}");
            }
        }
    }
}
