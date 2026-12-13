// SPDX-License-Identifier: LGPL-2.1-or-later
//! Fixed-function blending on caller-supplied ID3DXMesh objects. API and ABI
//! references: Wine 12.0-rc2 include/d3dx9mesh.h (C) 2009 David Adam,
//! 2010 Tony Wasserka, and the Direct3D 9 SDK documentation for
//! ID3DXSkinInfo::ConvertTo[Indexed]BlendedMesh, D3DXBONECOMBINATION,
//! D3DXCreateSkinInfoFromBlendedMesh, and indexed vertex blending.
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxbonecombination>
//!
//! Preserve face order. A new subset starts at a material change or when the
//! next triangle would exceed the palette. Vertices are shared within each
//! subset and duplicated across subsets, so its palette is unambiguous.

use super::super::{
    blob, mesh,
    mesh_cpu::Mesh,
    mesh_parts::{device, Geometry},
};
use super::{
    check, run, state, storage, Element, Hr, Layout, Skin, This, D3DERR_INVALIDCALL, FLOAT3,
    POSITION,
};
use crate::types::{E_OUTOFMEMORY, HRESULT};
use std::ffi::c_void;
use std::mem::size_of;

type Object = *mut c_void;
const UNUSED: u32 = u32::MAX;
const WEIGHTS: u8 = 1;
const INDICES: u8 = 2;
const UBYTE4: u8 = 5;
const MAX_PALETTE: usize = 256;
const MAX_WEIGHTS: usize = 4;
const ROW_BYTES: usize = 32; // Win64 D3DXBONECOMBINATION, pointer at +24.

fn filled<T: Clone>(n: usize, value: T) -> Hr<Vec<T>> {
    let mut v = storage(n)?;
    v.resize(n, value);
    Ok(v)
}

unsafe fn read<T: Copy>(src: *const T, n: usize) -> Hr<Vec<T>> {
    let mut result = storage(n)?;
    check(src, n, false)?;
    for i in 0..n {
        result.push(src.add(i).read_unaligned());
    }
    Ok(result)
}

#[derive(Clone, Copy, Default)]
struct Weights {
    pairs: [(u32, f32); MAX_WEIGHTS],
    count: u8,
}

impl Weights {
    fn entries(&self) -> &[(u32, f32)] {
        &self.pairs[..self.count as usize]
    }

    fn add(&mut self, id: u32, value: f32) -> Hr {
        if !value.is_finite() || value < 0. || id == UNUSED {
            return Err(D3DERR_INVALIDCALL);
        }
        if value == 0. {
            return Ok(());
        }
        let count = self.count as usize;
        if let Some((_, w)) = self.pairs[..count].iter_mut().find(|p| p.0 == id) {
            *w += value;
            if !w.is_finite() {
                return Err(D3DERR_INVALIDCALL);
            }
        } else {
            let Some(p) = self.pairs.get_mut(count) else {
                log::warn!("ID3DXSkinInfo blending exceeds four active weights on one vertex");
                return Err(D3DERR_INVALIDCALL);
            };
            *p = (id, value);
            self.count += 1;
        }
        Ok(())
    }

    fn collect(skin: &Skin) -> Hr<Vec<Self>> {
        let mut result = filled(skin.vertices as usize, Self::default())?;
        for (id, bone) in skin.bones.iter().enumerate() {
            for &(v, w) in &bone.influences {
                let vertex = result.get_mut(v as usize).ok_or(D3DERR_INVALIDCALL)?;
                if !w.is_finite() || w < 0. {
                    return Err(D3DERR_INVALIDCALL);
                }
                if w >= skin.minimum {
                    vertex.add(id as u32, w)?;
                }
            }
        }
        Ok(result)
    }

    fn encode(&self, target: &mut [u8], palette: &[u32], width: usize, indexed: bool) -> Hr {
        let mut indices = [0u8; MAX_WEIGHTS];
        let mut weights = [0.0; MAX_WEIGHTS];
        let mut sum = 0.0f64;
        let mut last = 0;
        for (i, &(bone, weight)) in self.entries().iter().enumerate() {
            let id = palette
                .iter()
                .position(|&v| v == bone)
                .ok_or(D3DERR_INVALIDCALL)?;
            let component = if indexed { i } else { id };
            if component >= width {
                return Err(D3DERR_INVALIDCALL);
            }
            indices[component] = id as u8;
            weights[component] = weight;
            sum += f64::from(weight);
            last = last.max(component);
        }
        if sum == 0.0 {
            // A fixed-function blend has a final implicit weight. There is
            // no representation of a vertex with zero active bones.
            return Err(D3DERR_INVALIDCALL);
        }
        // Normalize after pruning and encode the last active component as
        // the remainder, leaving inactive palette slots at exactly zero.
        let mut remainder = 1.0f32;
        for (i, &w) in weights[..width - 1].iter().enumerate() {
            let value = if i == last {
                remainder
            } else {
                ((f64::from(w) / sum) as f32).min(remainder)
            };
            remainder -= value;
            target[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        if indexed {
            target[(width - 1) * 4..width * 4].copy_from_slice(&indices);
        }
        Ok(())
    }
}

fn vertex_data(source: &Geometry, index: u32) -> &[u8] {
    let start = source.layout.stride * index as usize;
    &source.vertices[start..start + source.layout.stride]
}

// The fixed-function declaration stores N-1 FLOAT weights followed by an
// optional UBYTE4 palette index. Keep every non-blending attribute intact.
fn blend_layout(input: &Layout, width: usize, indexed: bool) -> Hr<Layout> {
    let attributes = input.attributes();
    let Some((position, rest)) = attributes.split_first() else {
        return Err(D3DERR_INVALIDCALL);
    };
    let extra = usize::from(width > 1) + usize::from(indexed);
    if input.count + extra >= 64
        || (
            position.usage,
            position.usage_index,
            position.elem_type,
            position.method,
            position.offset,
        ) != (POSITION, 0, FLOAT3, 0, 0)
        || rest
            .iter()
            .any(|e| e.offset < 12 || matches!(e.usage, WEIGHTS | INDICES | 9) || e.method != 0)
    {
        log::warn!(
            "ID3DXSkinInfo blending requires a FLOAT3 position followed by unblended attributes"
        );
        return Err(D3DERR_INVALIDCALL);
    }
    let mut next = [mesh::END; 64];
    next[0] = *position;
    let mut i = 1;
    let mut shift = 0;
    if width > 1 {
        next[i] = Element {
            offset: 12,
            usage: WEIGHTS,
            elem_type: (width - 2) as u8,
            ..Element::default()
        };
        shift += ((width - 1) * 4) as u16;
        i += 1;
    }
    if indexed {
        next[i] = Element {
            offset: 12 + shift,
            usage: INDICES,
            elem_type: UBYTE4,
            ..Element::default()
        };
        shift += 4;
        i += 1;
    }
    for &elem in rest {
        next[i] = Element {
            offset: elem.offset.checked_add(shift).ok_or(D3DERR_INVALIDCALL)?,
            ..elem
        };
        i += 1;
    }
    unsafe { Layout::read(next.as_ptr()) }
}

struct Group {
    material: u32,
    first_face: usize,
    count: usize,
    palette: Vec<u32>,
}

// A single face can reference at most 3 * 4 different bones.
fn face_palette<'a>(vertices: &[Weights], face: [u32; 3], ids: &'a mut [u32; 12]) -> Hr<&'a [u32]> {
    let mut count = 0;
    for index in face {
        let entry = &vertices[index as usize];
        if entry.count == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        for &(id, _) in entry.entries() {
            if !ids[..count].contains(&id) {
                ids[count] = id;
                count += 1;
            }
        }
    }
    Ok(&ids[..count])
}

struct Plan {
    indexed: bool,
    width: usize,
    capacity: usize,
    groups: Vec<Group>,
}

impl Plan {
    fn new(
        source: &Geometry,
        attributes: &[u32],
        weights: &[Weights],
        indexed_size: Option<u32>,
    ) -> Hr<Self> {
        let mut width = 0;
        let mut ids = [0; 12];
        for &face in &source.faces {
            let face_width = face_palette(weights, face, &mut ids)?.len();
            let n = if let Some(size) = indexed_size {
                if face_width > size as usize {
                    return Err(D3DERR_INVALIDCALL);
                }
                face.iter()
                    .map(|&v| weights[v as usize].count as usize)
                    .max()
                    .unwrap_or(0)
            } else {
                face_width
            };
            width = width.max(n);
        }
        if !(1..=MAX_WEIGHTS).contains(&width) {
            log::warn!(
                "ID3DXSkinInfo::ConvertToBlendedMesh triangle needs {width} non-indexed matrices"
            );
            return Err(D3DERR_INVALIDCALL);
        }
        let capacity = indexed_size.map_or(width, |n| n as usize);
        let mut groups: Vec<Group> = Vec::new();
        for (i, (&face, &material)) in source.faces.iter().zip(attributes).enumerate() {
            let bones = face_palette(weights, face, &mut ids)?;
            let need_new = groups.last().is_none_or(|g| {
                g.material != material
                    || g.palette.len() + bones.iter().filter(|id| !g.palette.contains(id)).count()
                        > capacity
            });
            if need_new {
                if groups.len() >= super::MAX_LOCKED_BYTES / (size_of::<Group>() + capacity * 4) {
                    return Err(E_OUTOFMEMORY);
                }
                groups.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                groups.push(Group {
                    material,
                    first_face: i,
                    count: 0,
                    palette: storage(capacity)?,
                });
            }
            let group = groups.last_mut().ok_or(D3DERR_INVALIDCALL)?;
            group.count += 1;
            for &id in bones {
                if !group.palette.contains(&id) {
                    group.palette.push(id);
                }
            }
        }
        Ok(Self {
            indexed: indexed_size.is_some(),
            width,
            capacity,
            groups,
        })
    }
}

struct Blended {
    geometry: Geometry,
    remap: Vec<u32>,
    ranges: Vec<[u32; 5]>,
}

impl Plan {
    fn build(&self, source: &Geometry, weights: &[Weights]) -> Hr<Blended> {
        let layout = blend_layout(&source.layout, self.width, self.indexed)?;
        let shift = layout.stride - source.layout.stride;
        let mut vertices = Vec::new();
        let mut remap = Vec::new();
        let mut faces = storage(source.faces.len())?;
        let mut materials = storage(source.faces.len())?;
        let mut ranges = storage(self.groups.len())?;
        let mut last = filled(weights.len(), UNUSED)?;
        for (i, group) in self.groups.iter().enumerate() {
            let first_vertex = remap.len() as u32;
            let end = group.first_face + group.count;
            for &triangle in &source.faces[group.first_face..end] {
                let mut next = [0u32; 3];
                for (v, old) in next.iter_mut().zip(triangle) {
                    let slot = &mut last[old as usize];
                    if *slot == UNUSED || *slot < first_vertex {
                        let start = vertices.len();
                        if start + layout.stride > super::MAX_LOCKED_BYTES {
                            return Err(E_OUTOFMEMORY);
                        }
                        vertices
                            .try_reserve(layout.stride)
                            .map_err(|_| E_OUTOFMEMORY)?;
                        remap.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                        let input = vertex_data(source, old);
                        vertices.extend_from_slice(&input[..12]);
                        vertices.resize(start + 12 + shift, 0);
                        weights[old as usize].encode(
                            &mut vertices[start + 12..],
                            &group.palette,
                            self.width,
                            self.indexed,
                        )?;
                        vertices.extend_from_slice(&input[12..]);
                        *slot = remap.len() as u32;
                        remap.push(old);
                    }
                    *v = *slot;
                }
                faces.push(next);
                materials.push(i as u32);
            }
            ranges.push([
                i as u32,
                group.first_face as u32,
                group.count as u32,
                first_vertex,
                remap.len() as u32 - first_vertex,
            ]);
        }
        Ok(Blended {
            geometry: Geometry {
                layout,
                vertices,
                faces,
                attributes: materials,
                options: source.options,
            },
            remap,
            ranges,
        })
    }

    fn combinations(&self, mesh: &Blended) -> Hr<Vec<u8>> {
        let count = self.groups.len();
        let bytes = count
            .checked_mul(ROW_BYTES + self.capacity * 4)
            .ok_or(E_OUTOFMEMORY)?;
        // Construct the entire backing allocation before setting BoneId.
        // blob::new takes ownership of this Vec without moving its storage.
        let mut result = filled(bytes, 0u8)?;
        for (i, (group, range)) in self.groups.iter().zip(&mesh.ranges).enumerate() {
            let mut combination = *range;
            combination[0] = group.material;
            let row = i * ROW_BYTES;
            let data = count * ROW_BYTES + i * self.capacity * 4;
            for (n, value) in combination.into_iter().enumerate() {
                result[row + n * 4..row + n * 4 + 4].copy_from_slice(&value.to_le_bytes());
            }
            let address = result.as_ptr().wrapping_add(data) as u64;
            result[row + 24..row + 32].copy_from_slice(&address.to_le_bytes());
            for n in 0..self.capacity {
                let id = group.palette.get(n).copied().unwrap_or(UNUSED);
                result[data + n * 4..data + n * 4 + 4].copy_from_slice(&id.to_le_bytes());
            }
        }
        Ok(result)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Outputs {
    pub(super) adjacency: *mut u32,
    pub(super) face_remap: *mut u32,
    pub(super) vertex_remap: *mut Object,
    pub(super) max_influences: *mut u32,
    pub(super) combinations: *mut u32,
    pub(super) table: *mut Object,
    pub(super) mesh: *mut Object,
}

impl Outputs {
    fn check(self, faces: usize) -> Hr {
        check(self.max_influences, 1, true)?;
        check(self.combinations, 1, true)?;
        check(self.table, 1, true)?;
        check(self.mesh, 1, true)?;
        if !self.adjacency.is_null() {
            check(self.adjacency, faces * 3, true)?;
        }
        if !self.face_remap.is_null() {
            check(self.face_remap, faces, true)?;
        }
        if !self.vertex_remap.is_null() {
            check(self.vertex_remap, 1, true)?;
        }
        // Overlapping output fields would lose ownership of a COM result.
        let spans = [
            (self.max_influences as usize, 4),
            (self.combinations as usize, 4),
            (self.table as usize, 8),
            (self.mesh as usize, 8),
            (self.adjacency as usize, faces * 12),
            (self.face_remap as usize, faces * 4),
            (self.vertex_remap as usize, 8),
        ];
        for (i, &(a, na)) in spans.iter().enumerate() {
            if a != 0
                && spans[..i]
                    .iter()
                    .any(|&(b, nb)| b != 0 && a < b.saturating_add(nb) && b < a.saturating_add(na))
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        Ok(())
    }
}

pub(super) unsafe fn convert(
    this: This,
    mesh: Object,
    options: u32,
    palette: Option<u32>,
    adj_in: *const u32,
    out: Outputs,
) -> Hr {
    if palette.is_some_and(|n| n == 0 || n as usize > MAX_PALETTE) {
        return Err(D3DERR_INVALIDCALL);
    }
    out.check(0)?;
    // Release the skin lock before calling any guest-owned mesh or device.
    let weights = {
        let skin = state(this)?;
        Weights::collect(&skin)?
    };
    let mesh = Mesh(mesh);
    let source = Geometry::read(mesh)?;
    if source.vertices.len() / source.layout.stride != weights.len() {
        return Err(D3DERR_INVALIDCALL);
    }
    let count = source.faces.len();
    out.check(count)?;
    let adjacent = if !adj_in.is_null() {
        let data = read(adj_in, count * 3)?;
        if data.iter().any(|&i| i != UNUSED && i as usize >= count) {
            return Err(D3DERR_INVALIDCALL);
        }
        data
    } else if !out.adjacency.is_null() {
        super::super::adjacency::by_index(weights.len(), &source.faces)?
    } else {
        Vec::new()
    };
    let plan = Plan::new(&source, &source.attributes, &weights, palette)?;
    let target = plan.build(&source, &weights)?;
    let table = plan.combinations(&target)?;
    let mut remap = Vec::new();
    if !out.vertex_remap.is_null() {
        remap = storage(target.remap.len() * 4)?;
        for &index in &target.remap {
            remap.extend_from_slice(&index.to_le_bytes());
        }
    }
    let options = if options == 0 {
        source.options
    } else {
        options | (source.options & 1)
    };
    let options = options | u32::from(target.remap.len() > u16::MAX as usize);
    let object = target.geometry.create(device(mesh)?.ptr(), options)?;
    // Recheck all delayed outputs after the final guest callback.
    out.check(count)?;
    if !out.adjacency.is_null() {
        std::ptr::copy_nonoverlapping(
            adjacent.as_ptr().cast::<u8>(),
            out.adjacency.cast(),
            count * 12,
        );
    }
    if !out.face_remap.is_null() {
        for i in 0..count {
            out.face_remap.add(i).write_unaligned(i as u32);
        }
    }
    if !out.vertex_remap.is_null() {
        out.vertex_remap.write_unaligned(blob::new(remap));
    }
    out.max_influences.write_unaligned(plan.width as u32);
    out.combinations.write_unaligned(plan.groups.len() as u32);
    out.table.write_unaligned(blob::new(table));
    out.mesh.write_unaligned(object.into_raw());
    Ok(())
}

// Decode exactly the per-vertex streams used by D3D9 fixed-function
// blending. Non-indexed vertices select palette slots by component order.
struct Decoder {
    weights: Option<(usize, usize)>,
    indices: Option<(usize, bool)>,
}

impl Decoder {
    fn new(layout: &Layout, palette_size: usize) -> Hr<Self> {
        let mut result = Self {
            weights: None,
            indices: None,
        };
        for e in layout.attributes() {
            if !matches!(e.usage, WEIGHTS | INDICES) {
                continue;
            }
            if e.method != 0 || e.usage_index != 0 {
                return Err(D3DERR_INVALIDCALL);
            }
            match e.usage {
                WEIGHTS if result.weights.is_none() && e.elem_type <= 3 => {
                    result.weights = Some((e.offset as usize, e.elem_type as usize + 1));
                }
                INDICES if result.indices.is_none() && matches!(e.elem_type, 4 | UBYTE4) => {
                    result.indices = Some((e.offset as usize, e.elem_type == 4));
                }
                _ => {
                    log::warn!("D3DXCreateSkinInfoFromBlendedMesh unsupported or duplicate blend element, usage {} type {}", e.usage, e.elem_type);
                    return Err(D3DERR_INVALIDCALL);
                }
            }
        }
        let required = result.weights.map_or(1, |(_, n)| (n + 1).min(MAX_WEIGHTS));
        if result.indices.is_none() && palette_size != required {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(result)
    }

    fn decode(&self, vertex: &[u8], palette: &[u32]) -> Hr<Weights> {
        let mut indices = [0u8, 1, 2, 3];
        if let Some((offset, color)) = self.indices {
            indices.copy_from_slice(&vertex[offset..offset + 4]);
            if color {
                indices.swap(0, 2);
            }
        }
        let (base, n) = self.weights.unwrap_or((0, 0));
        let mut result = Weights::default();
        let mut remaining = 1.0f32;
        for (i, &slot) in indices[..(n + 1).min(MAX_WEIGHTS)].iter().enumerate() {
            let weight = if i == n {
                remaining
            } else {
                let start = base + 4 * i;
                let mut bytes = [0u8; 4];
                bytes.copy_from_slice(&vertex[start..start + 4]);
                let w = f32::from_le_bytes(bytes);
                if !w.is_finite() || w < 0. || w > remaining + 4. * f32::EPSILON {
                    return Err(D3DERR_INVALIDCALL);
                }
                remaining = (remaining - w).max(0.);
                w
            };
            if weight > 0. {
                let id = *palette.get(slot as usize).ok_or(D3DERR_INVALIDCALL)?;
                result.add(id, weight)?;
            }
        }
        if n == MAX_WEIGHTS && remaining > 4. * f32::EPSILON {
            return Err(D3DERR_INVALIDCALL);
        }
        result.pairs[..result.count as usize].sort_unstable_by_key(|p| p.0);
        Ok(result)
    }
}

unsafe fn decode(mesh: Mesh, num_bones: u32, combinations: *const c_void) -> Hr<Skin> {
    let capacity = num_bones as usize;
    if !(1..=MAX_PALETTE).contains(&capacity) || combinations.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    let source = Geometry::read_base(mesh)?;
    let vertices = source.vertices.len() / source.layout.stride;
    let decoder = Decoder::new(&source.layout, capacity)?;
    let mut ranges = mesh.attribute_table(source.faces.len() as u32)?;
    if ranges.is_empty() || ranges.len() > super::MAX_LOCKED_BYTES / (ROW_BYTES + capacity * 4) {
        return Err(D3DERR_INVALIDCALL);
    }
    check(combinations.cast::<[u8; ROW_BYTES]>(), ranges.len(), false)?;
    ranges.sort_unstable_by_key(|r| r[1]);
    let mut used = filled(ranges.len(), false)?;
    let mut mapped = filled(vertices, Weights::default())?;
    let mut next_face = 0;
    let mut bone_count = 0;
    for &[id, first, n, base, len] in &ranges {
        let seen = used.get_mut(id as usize).ok_or(D3DERR_INVALIDCALL)?;
        if *seen || first != next_face || n == 0 || len == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        *seen = true;
        next_face = first
            .checked_add(n)
            .filter(|&v| v as usize <= source.faces.len())
            .ok_or(D3DERR_INVALIDCALL)?;
        let end = base
            .checked_add(len)
            .filter(|&v| v as usize <= vertices)
            .ok_or(D3DERR_INVALIDCALL)?;
        let row = combinations.cast::<u8>().add(id as usize * ROW_BYTES);
        let [_, f, nf, v, nv] = row.cast::<[u32; 5]>().read_unaligned();
        if (f, nf, v, nv) != (first, n, base, len) {
            return Err(D3DERR_INVALIDCALL);
        }
        let ids = row.add(24).cast::<*const u32>().read_unaligned();
        let palette = read(ids, capacity)?;
        // NumBones specifies the number of entries per BoneId array.
        // Original bone numbers can be larger than the local palette.
        for &bone in &palette {
            if bone != UNUSED {
                bone_count = bone_count.max(bone + 1);
            }
        }
        for &vertex in source.faces[first as usize..next_face as usize]
            .iter()
            .flatten()
        {
            if !(base..end).contains(&vertex) {
                return Err(D3DERR_INVALIDCALL);
            }
            let value = decoder.decode(vertex_data(&source, vertex), &palette)?;
            let old = &mut mapped[vertex as usize];
            if old.count != 0 && old.entries() != value.entries() {
                // A shared vertex cannot carry two incompatible palettes.
                return Err(D3DERR_INVALIDCALL);
            }
            *old = value;
        }
    }
    if next_face as usize != source.faces.len() || bone_count == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut result = Skin::new(vertices as u32, source.layout, bone_count)?;
    for (vertex, weights) in mapped.iter().enumerate() {
        for &(bone, value) in weights.entries() {
            let list = &mut result.bone_mut(bone)?.influences;
            list.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            list.push((vertex as u32, value));
            result.total += 1;
        }
    }
    Ok(result)
}

pub unsafe extern "win64" fn D3DXCreateSkinInfoFromBlendedMesh(
    mesh: Object,
    num_bones: u32,
    combinations: *const c_void,
    out: *mut Object,
) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        let skin = decode(Mesh(mesh), num_bones, combinations)?;
        check(out, 1, true)?;
        skin.publish(out);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::mesh_object::{tests::TestDevice, D3DXCreateMeshFVF};
    use super::super::{
        convert as convert_plain, convert_indexed, set_influences, D3DXCreateSkinInfoFVF,
    };
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw};
    use crate::types::{E_FAIL, S_OK};
    use std::ptr::{null, null_mut};
    const READONLY: u32 = 0x10;

    unsafe fn setup(device: &mut TestDevice, wide: bool) -> (This, Object) {
        let mut raw = null_mut();
        assert_eq!(D3DXCreateSkinInfoFVF(4, 0x102, 4, &mut raw), S_OK);
        let this: This = raw.cast();
        assert_eq!(
            set_influences(this, 0, 2, [0, 1].as_ptr(), [1., 0.25].as_ptr()),
            S_OK
        );
        assert_eq!(
            set_influences(this, 1, 2, [1, 2].as_ptr(), [0.75, 1.].as_ptr()),
            S_OK
        );
        assert_eq!(set_influences(this, 3, 1, &3, &1.), S_OK);
        assert_eq!(
            D3DXCreateMeshFVF(2, 4, 0x220 | u32::from(wide), 0x102, device.ptr(), &mut raw),
            S_OK
        );
        let mesh = Mesh(raw);
        mesh.with_buffer(15, 0, |p| {
            for i in 0..4 {
                p.cast::<[f32; 5]>()
                    .add(i)
                    .write_unaligned([i as f32, 2., 3., 0.125, 0.75]);
            }
            Ok(())
        })
        .unwrap();
        mesh.with_buffer(17, 0, |p| {
            if wide {
                p.cast::<[u32; 6]>().write_unaligned([0, 1, 2, 1, 3, 2]);
            } else {
                p.cast::<[u16; 6]>().write_unaligned([0, 1, 2, 1, 3, 2]);
            }
            Ok(())
        })
        .unwrap();
        mesh.with_buffer(24, 0, |p| {
            p.cast::<[u32; 2]>().write_unaligned([8, 9]);
            Ok(())
        })
        .unwrap();
        (this, raw)
    }

    unsafe fn blob_data(blob: Object, expected: usize) -> *mut u8 {
        assert_eq!(com_call_slot_raw(blob, 4, &[]).unwrap() as usize, expected);
        let data = com_call_slot_raw(blob, 3, &[]).unwrap() as *mut u8;
        assert!(!data.is_null());
        data
    }

    #[test]
    fn indexed_and_plain_blends_preserve_attributes_adjacency_and_recover_weights() {
        unsafe {
            let mut device = TestDevice::new();
            for indexed in [false, true] {
                let (skin, raw) = setup(&mut device, indexed);
                let mut adjacent = [UNUSED, 1, UNUSED, UNUSED, UNUSED, 0];
                let mut face_map = [UNUSED; 2];
                let mut remap = null_mut();
                let mut max = 0;
                let mut count = 0;
                let mut table = null_mut();
                let mut unaligned = [0xadu8; 10];
                let out = unaligned.as_mut_ptr().add(1).cast::<Object>();
                let result = if indexed {
                    convert_indexed(
                        skin,
                        raw,
                        0x220,
                        4,
                        adjacent.as_ptr(),
                        adjacent.as_mut_ptr(),
                        face_map.as_mut_ptr(),
                        &mut remap,
                        &mut max,
                        &mut count,
                        &mut table,
                        out,
                    )
                } else {
                    convert_plain(
                        skin,
                        raw,
                        0x220,
                        adjacent.as_ptr(),
                        adjacent.as_mut_ptr(),
                        face_map.as_mut_ptr(),
                        &mut remap,
                        &mut max,
                        &mut count,
                        &mut table,
                        out,
                    )
                };
                assert_eq!(result, S_OK);
                assert_eq!((unaligned[0], unaligned[9]), (0xad, 0xad));
                assert_eq!((max, count), (if indexed { 2 } else { 3 }, 2));
                assert_eq!(adjacent, [UNUSED, 1, UNUSED, UNUSED, UNUSED, 0]);
                assert_eq!(face_map, [0, 1]);
                let order = blob_data(remap, 24).cast::<[u32; 6]>().read_unaligned();
                assert_eq!(order, [0, 1, 2, 1, 3, 2]);
                let mesh = Mesh(out.read_unaligned());
                assert_eq!(mesh.get(4), Ok(2));
                assert_eq!(mesh.get(5), Ok(6));
                assert_eq!(mesh.get(6), Ok(if indexed { 0x1108 } else { 0x108 }));
                assert_eq!(mesh.get(8), Ok(28));
                assert_eq!(mesh.get(9), Ok(0x220 | u32::from(indexed)));
                assert_eq!(
                    mesh.attribute_table(2).unwrap(),
                    [[0, 0, 1, 0, 3], [1, 1, 1, 3, 3]]
                );
                mesh.with_buffer(15, READONLY, |p| {
                    for (i, &old) in order.iter().enumerate() {
                        let v = p.add(i * 28);
                        assert_eq!(v.cast::<[f32; 3]>().read_unaligned(), [old as f32, 2., 3.]);
                        assert_eq!(v.add(20).cast::<[f32; 2]>().read_unaligned(), [0.125, 0.75]);
                        if old == 1 {
                            assert_eq!(v.add(12).cast::<f32>().read_unaligned(), 0.25);
                            if indexed {
                                assert_eq!(
                                    v.add(16).cast::<[u8; 4]>().read_unaligned(),
                                    [0, 1, 0, 0]
                                );
                            } else {
                                assert_eq!(v.add(16).cast::<f32>().read_unaligned(), 0.75);
                            }
                        }
                    }
                    Ok(())
                })
                .unwrap();
                let capacity = if indexed { 4 } else { 3 };
                let base = blob_data(table, 64 + capacity * 8);
                assert_eq!(base.cast::<[u32; 5]>().read_unaligned(), [8, 0, 1, 0, 3]);
                assert_eq!(
                    base.add(32).cast::<[u32; 5]>().read_unaligned(),
                    [9, 1, 1, 3, 3]
                );
                for i in 0..2 {
                    let ids = base.add(i * 32 + 24).cast::<*mut u32>().read_unaligned();
                    assert_eq!(ids.cast::<u8>(), base.add(64 + i * capacity * 4));
                    assert_eq!(
                        ids.cast::<[u32; 3]>().read_unaligned(),
                        [0, 1, if i == 0 { UNUSED } else { 3 }]
                    );
                    if indexed {
                        assert_eq!(ids.add(3).read_unaligned(), UNUSED);
                    }
                }
                let mut copy = [0xadu8; 66];
                let unaligned_table = copy.as_mut_ptr().add(1);
                std::ptr::copy_nonoverlapping(base, unaligned_table, 64);
                let mut recovered = null_mut();
                assert_eq!(
                    D3DXCreateSkinInfoFromBlendedMesh(
                        mesh.0,
                        capacity as u32,
                        unaligned_table.cast(),
                        &mut recovered
                    ),
                    S_OK
                );
                {
                    let result = state(recovered.cast()).unwrap();
                    assert_eq!(
                        (result.vertices, result.bones.len(), result.total),
                        (6, 4, 8)
                    );
                    assert_eq!(result.bones[0].influences, [(0, 1.), (1, 0.25), (3, 0.25)]);
                    assert_eq!(
                        result.bones[1].influences,
                        [(1, 0.75), (2, 1.), (3, 0.75), (5, 1.)]
                    );
                    assert!(result.bones[2].influences.is_empty());
                    assert_eq!(result.bones[3].influences, [(4, 1.)]);
                }
                assert_eq!(com_call_release(recovered), 0);
                recovered = 1usize as Object;
                // An invalid pointer or a range that no longer corresponds
                // to the attribute table must fail without publishing a skin.
                for (offset, bad) in [(4usize, u32::MAX as u64), (24usize, 1u64)] {
                    std::ptr::copy_nonoverlapping(base, unaligned_table, 64);
                    unaligned_table
                        .add(offset)
                        .cast::<u64>()
                        .write_unaligned(bad);
                    assert_eq!(
                        D3DXCreateSkinInfoFromBlendedMesh(
                            mesh.0,
                            capacity as u32,
                            unaligned_table.cast(),
                            &mut recovered
                        ),
                        D3DERR_INVALIDCALL
                    );
                    assert_eq!(recovered as usize, 1);
                }
                assert_eq!((copy[0], copy[65]), (0xad, 0xad));
                for obj in [mesh.0, table, remap, raw, skin.cast()] {
                    assert_eq!(com_call_release(obj), 0);
                }
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
        }
    }

    #[test]
    fn invalid_blends_and_device_failures_leave_all_outputs_unchanged() {
        unsafe {
            let mut device = TestDevice::new();
            let (skin, mesh) = setup(&mut device, false);
            let mut max = 77;
            let mut count = 88;
            let mut table = 1usize as Object;
            let mut out = 2usize as Object;
            let mut face_map = [99, 99];
            let check_failure = |palette, max, count, table, out, face_map| {
                convert_indexed(
                    skin,
                    mesh,
                    0x220,
                    palette,
                    null(),
                    null_mut(),
                    face_map,
                    null_mut(),
                    max,
                    count,
                    table,
                    out,
                )
            };
            for palette in [0, 1, 2, 257, u32::MAX] {
                assert_eq!(
                    check_failure(
                        palette,
                        &mut max,
                        &mut count,
                        &mut table,
                        &mut out,
                        face_map.as_mut_ptr()
                    ),
                    D3DERR_INVALIDCALL
                );
            }
            let same = &mut table as *mut Object;
            assert_eq!(
                check_failure(4, &mut max, &mut count, same, same, face_map.as_mut_ptr()),
                D3DERR_INVALIDCALL
            );
            for slot in [11, 12, 86, 26, 27] {
                device.fail.set(slot);
                assert_eq!(
                    check_failure(
                        4,
                        &mut max,
                        &mut count,
                        &mut table,
                        &mut out,
                        face_map.as_mut_ptr()
                    ),
                    E_FAIL
                );
                assert_eq!((device.live.get(), device.refs()), (3, 2));
            }
            device.fail.set(0);
            for bad in [0., -1., f32::NAN, f32::INFINITY] {
                assert_eq!(set_influences(skin, 3, 1, &3, &bad), S_OK);
                assert_eq!(
                    check_failure(
                        4,
                        &mut max,
                        &mut count,
                        &mut table,
                        &mut out,
                        face_map.as_mut_ptr()
                    ),
                    D3DERR_INVALIDCALL
                );
            }
            assert_eq!(
                (max, count, table as usize, out as usize, face_map),
                (77, 88, 1, 2, [99, 99])
            );
            assert_eq!(com_call_release(mesh), 0);
            assert_eq!(com_call_release(skin.cast()), 0);
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }
}
