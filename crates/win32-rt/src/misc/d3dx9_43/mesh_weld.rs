// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{mesh.c,tests/mesh.c} and
// include/d3dx9mesh.h. Copyright (C) 2005 Henri Verbeet, 2006 Ivan Gyurdiev,
// 2008-2009 David Adam, 2008 Luis Busquets, 2009 Henri Verbeet for CodeWeavers,
// 2010 Tony Wasserka, 2011 Dylan Smith, 2011 Michael Mc Donnell,
// 2013 Christian Costa. See LICENSE-LGPL-2.1.
//! ID3DXMesh welding. Adjacency defines the possible replacements. Partial
//! matches snap whole matching declaration elements, preserving unmatched
//! elements and any padding. The mesh owns compaction and its remap buffers.

use super::mesh::{Layout, TYPE_SIZE};
use super::mesh_cpu::{read_triangles, reserve, Mesh, BASE_LOCK_INDEX, BASE_LOCK_VERTEX};
use super::mesh_object::{unpack, MAX_BUFFER};
use super::{checked_method, checked_range, D3DERR_INVALIDCALL, D3DVERTEXELEMENT9 as Element};
use crate::types::{E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::size_of;

type Hr<T = ()> = Result<T, HRESULT>;
type Object = *mut c_void;

// D3DXWELDEPSILONS contains six scalar FLOATs, eight texture-coordinate
// tolerances, then the tangent, binormal and tessellation factor tolerances.
type Epsilons = [f32; 17];
const DEFAULT_EPSILON: f32 = 1.0e-6;
const ALL: u32 = 1;
const PARTIAL: u32 = 2;
const KEEP: u32 = 4;
const NO_SPLIT: u32 = 8;
const COMPACT: u32 = 0x0100_0000;
const UNUSED: u32 = u32::MAX;

fn epsilon(element: &Element, values: &Epsilons) -> Hr<f32> {
    let e = match (element.usage, element.usage_index) {
        (0, _) => values[0],
        (1, _) => values[1],
        (3, _) => values[2],
        (4, _) => values[3],
        (5, i) => values[6 + usize::from(i.min(7))],
        (6, _) => values[14],
        (7, _) => values[15],
        (8, _) => values[16],
        (10, 0) => values[5],
        (10, 1) => values[4],
        (10, _) => DEFAULT_EPSILON,
        // No tolerance field exists for blend indices, transformed
        // positions, fog, depth or sample. Require an exact component match.
        (2 | 9 | 11..=13, _) => 0.,
        _ => return Err(D3DERR_INVALIDCALL),
    };
    if !e.is_finite() {
        crate::report_boundary_nan(
            "D3DXWeldVertices",
            &e as *const f32 as usize,
            4,
            "non-finite weld epsilon",
        );
        return Err(D3DERR_INVALIDCALL);
    }
    if e < 0. {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(e)
}

struct Field {
    ty: u8,
    offset: usize,
    bytes: usize,
    tolerance: f32,
}

impl Field {
    fn new(element: &Element, values: &Epsilons) -> Hr<Self> {
        let ty = element.elem_type;
        if element.method != 0 || element.usage_index > 15 || ty > 16 {
            return Err(D3DERR_INVALIDCALL);
        }
        let tolerance = epsilon(element, values)?;
        // Compare quantized fields in storage units, avoiding a lossy
        // round-trip through normalized floats at the epsilon threshold.
        let scale = match ty {
            4 | 8 => 255.,
            9 | 10 => 32767.,
            11 | 12 => 65535.,
            14 => 511.,
            _ => 1.,
        };
        Ok(Self {
            ty,
            offset: usize::from(element.offset),
            bytes: usize::from(TYPE_SIZE[ty as usize]),
            tolerance: tolerance * scale,
        })
    }

    fn matches(&self, a: &[u8], b: &[u8]) -> Hr<bool> {
        let tolerance = self.tolerance;
        let limit = tolerance as u32;
        let equal = match self.ty {
            0..=3 | 15 | 16 => {
                let a = unpack(self.ty, a)?;
                let b = unpack(self.ty, b)?;
                a.into_iter()
                    .zip(b)
                    .all(|(x, y)| (x - y).abs() <= tolerance)
            }
            4 | 5 | 8 => a
                .iter()
                .zip(b)
                .all(|(&x, &y)| u32::from(x.abs_diff(y)) <= limit),
            6 | 7 | 9..=12 => {
                let lane = |bytes: &[u8]| {
                    let pair = [bytes[0], bytes[1]];
                    if self.ty >= 11 {
                        i32::from(u16::from_le_bytes(pair))
                    } else {
                        i32::from(i16::from_le_bytes(pair))
                    }
                };
                a.chunks_exact(2)
                    .zip(b.chunks_exact(2))
                    .all(|(x, y)| lane(x).abs_diff(lane(y)) <= limit)
            }
            13 | 14 => {
                let word =
                    |bytes: &[u8]| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                let (x, y) = (word(a), word(b));
                [0, 10, 20, 30]
                    .into_iter()
                    .all(|shift| ((x >> shift) & 1023u32).abs_diff((y >> shift) & 1023u32) <= limit)
            }
            _ => return Err(D3DERR_INVALIDCALL),
        };
        Ok(equal)
    }
}

struct Declaration {
    fields: Vec<Field>,
    stride: usize,
    size: usize,
}

impl Declaration {
    unsafe fn read(mesh: Mesh, count: u32, epsilons: *const Epsilons) -> Hr<Self> {
        let values = if epsilons.is_null() {
            // Microsoft Learn, D3DXWeldVertices specifies this default for
            // every member when the caller omits the epsilon structure.
            [DEFAULT_EPSILON; 17]
        } else {
            checked_range(epsilons, 1, false)?;
            epsilons.read_unaligned()
        };
        let declaration = mesh.declaration(false)?;
        let layout = Layout::read(declaration.as_ptr())?;
        let stride = mesh.get(8)? as usize;
        if layout.stride == 0 || stride < layout.stride {
            return Err(D3DERR_INVALIDCALL);
        }
        let size = stride
            .checked_mul(count as usize)
            .filter(|&n| n <= MAX_BUFFER)
            .ok_or(E_OUTOFMEMORY)?;
        let mut fields = reserve(layout.count)?;
        for attribute in layout.attributes() {
            fields.push(Field::new(attribute, &values)?);
        }
        Ok(Self {
            fields,
            stride,
            size,
        })
    }

    fn snap(&self, data: &mut [u8], vertex: usize, representative: usize) -> Hr<bool> {
        let mut full = true;
        for field in &self.fields {
            let dst = vertex * self.stride + field.offset;
            let src = representative * self.stride + field.offset;
            let from = src..src + field.bytes;
            if field.matches(&data[dst..dst + field.bytes], &data[from.clone()])? {
                data.copy_within(from, dst);
            } else {
                full = false;
            }
        }
        Ok(full)
    }
}

fn status(hr: u64) -> Hr {
    if (hr as HRESULT) < 0 {
        Err(hr as HRESULT)
    } else {
        Ok(())
    }
}

unsafe fn neighbors(mesh: Mesh, faces: u32, input: *const u32) -> Hr<Vec<u32>> {
    let n = faces as usize * 3;
    let mut result = reserve(n)?;
    if input.is_null() {
        result.resize(n, UNUSED);
        // ID3DXBaseMesh::GenerateAdjacency(this, FLOAT, DWORD*). The
        // epsilon occupies XMM1, and the third parameter still uses R8.
        let (hr, _) = crate::call_guest8_xmm(
            checked_method(mesh.0, 22)?,
            mesh.0 as u64,
            0,
            result.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
            0,
            [0, u128::from(DEFAULT_EPSILON.to_bits()), 0, 0],
        );
        status(hr)?;
    } else {
        checked_range(input, n, false)?;
        for i in 0..n {
            result.push(input.add(i).read_unaligned());
        }
    }
    Ok(result)
}

struct Outputs {
    adjacency: *mut u32,
    faces: *mut u32,
    vertices: *mut Object,
}

impl Outputs {
    fn check(&self, count: usize) -> Hr {
        if !self.adjacency.is_null() {
            checked_range(self.adjacency, 3 * count, true)?;
        }
        if !self.faces.is_null() {
            checked_range(self.faces, count, true)?;
        }
        if !self.vertices.is_null() {
            checked_range(self.vertices, 1, true)?;
        }
        Ok(())
    }
}

struct Weld {
    mesh: Mesh,
    flags: u32,
    faces: u32,
    wide: bool,
    reps: Vec<u32>,
    declaration: Option<Declaration>,
}

impl Weld {
    unsafe fn apply(&mut self) -> Hr {
        let mesh = self.mesh;
        let vertices = self.reps.len();
        mesh.with_buffer(BASE_LOCK_INDEX, 0, |indices| {
            let triangles = read_triangles(indices.cast(), self.faces, vertices as u32, self.wide)?;
            let mut last_face = reserve(vertices)?;
            last_face.resize(vertices, UNUSED);
            for (i, face) in triangles.iter().enumerate() {
                for &v in face {
                    last_face[v as usize] = i as u32;
                }
            }
            // Process each referenced vertex only once. A representative
            // must itself be referenced and be the root of its class.
            for (i, &r) in self.reps.iter().enumerate() {
                if last_face[i] != UNUSED
                    && (last_face[r as usize] == UNUSED || self.reps[r as usize] != r)
                {
                    return Err(D3DERR_INVALIDCALL);
                }
            }
            let groups = mesh.with_buffer(24, 0x10, |data| {
                let p = data.cast::<u32>();
                checked_range(p, triangles.len(), false)?;
                let mut groups = reserve(triangles.len())?;
                for i in 0..triangles.len() {
                    groups.push(p.add(i).read_unaligned());
                }
                Ok(groups)
            })?;
            let bytes = triangles.len() * 3 * if self.wide { 4 } else { 2 };
            let mut update = |mut staged: Option<(&Declaration, &mut [u8])>| -> Hr {
                for (v, rep) in self.reps.iter_mut().enumerate() {
                    if *rep as usize == v || last_face[v] == UNUSED {
                        continue;
                    }
                    let r = *rep as usize;
                    let matched = if let Some((decl, data)) = &mut staged {
                        decl.snap(data, v, r)?
                    } else {
                        true
                    };
                    if !matched
                        || self.flags & KEEP != 0
                        || (self.flags & NO_SPLIT == 0
                            && groups[last_face[v] as usize] != groups[last_face[r] as usize])
                    {
                        *rep = v as u32;
                    }
                }
                Ok(())
            };
            if let Some(decl) = &self.declaration {
                mesh.with_buffer(BASE_LOCK_VERTEX, 0, |p| {
                    checked_range(p, decl.size, false)?;
                    checked_range(p, decl.size, true)?;
                    checked_range(indices, bytes, true)?;
                    let mut data = reserve(decl.size)?;
                    data.resize(decl.size, 0u8);
                    std::ptr::copy(p, data.as_mut_ptr(), decl.size);
                    update(Some((decl, &mut data)))?;
                    std::ptr::copy(data.as_ptr(), p, decl.size);
                    Ok(())
                })?;
            } else {
                update(None)?;
            }
            checked_range(indices, bytes, true)?;
            for (i, face) in triangles.into_iter().enumerate() {
                let remapped = face.map(|v| self.reps[v as usize]);
                if self.wide {
                    indices.cast::<[u32; 3]>().add(i).write_unaligned(remapped);
                } else {
                    // Every replacement was itself referenced in the
                    // original 16-bit index array, so it fits a WORD.
                    indices
                        .cast::<[u16; 3]>()
                        .add(i)
                        .write_unaligned(remapped.map(|v| v as u16));
                }
            }
            Ok(())
        })
    }
}

unsafe fn weld(
    mesh: Mesh,
    flags: u32,
    epsilons: *const Epsilons,
    adjacency: *const u32,
    out: Outputs,
) -> Hr {
    // The no-flags case in Wine tests/mesh.c uses partial matching.
    let flags = if flags == 0 { PARTIAL } else { flags };
    if flags & !(ALL | PARTIAL | KEEP | NO_SPLIT) != 0
        || flags & (ALL | PARTIAL) == 0
        || flags & KEEP != 0 && flags & PARTIAL == 0
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let faces = mesh.get(4)?;
    let vertices = mesh.get(5)?;
    let wide = mesh.get(9)? & 1 != 0;
    if faces == 0 || vertices == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    if faces as usize > MAX_BUFFER / size_of::<[u32; 3]>()
        || vertices as usize > MAX_BUFFER / size_of::<u32>()
    {
        return Err(E_OUTOFMEMORY);
    }
    out.check(faces as usize)?;
    checked_method(mesh.0, 27)?;
    let declaration = if flags & PARTIAL != 0 {
        Some(Declaration::read(mesh, vertices, epsilons)?)
    } else {
        None
    };
    let neighbors = neighbors(mesh, faces, adjacency)?;
    let reps = mesh
        .point_reps(neighbors.as_ptr(), faces, vertices)?
        .ok_or(D3DERR_INVALIDCALL)?;
    Weld {
        mesh,
        flags,
        faces,
        wide,
        reps,
        declaration,
    }
    .apply()?;
    out.check(faces as usize)?;
    // OptimizeInplace allocates and publishes the caller-owned ID3DXBuffer.
    // Invoke only after unlocking every mesh buffer, including attributes.
    status(crate::call_guest8(
        checked_method(mesh.0, 27)?,
        mesh.0 as u64,
        COMPACT as u64,
        neighbors.as_ptr() as u64,
        out.adjacency as u64,
        out.faces as u64,
        out.vertices as u64,
        0,
        0,
    ))
}

pub unsafe extern "win64" fn D3DXWeldVertices(
    mesh: *mut c_void,
    flags: u32,
    epsilons: *const [f32; 17],
    adjacency: *const u32,
    adjacency_out: *mut u32,
    face_remap: *mut u32,
    vertex_remap: *mut *mut c_void,
) -> HRESULT {
    weld(
        Mesh(mesh),
        flags,
        epsilons,
        adjacency,
        Outputs {
            adjacency: adjacency_out,
            faces: face_remap,
            vertices: vertex_remap,
        },
    )
    .err()
    .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::mesh_object::{tests::TestDevice, D3DXCreateMeshFVF, Interface};
    use super::*;
    use crate::types::E_FAIL;
    use std::ptr::{null, null_mut};

    const ADJ: [u32; 6] = [UNUSED, 1, UNUSED, UNUSED, UNUSED, 0];
    const ORIGINAL: [[u32; 3]; 2] = [[0, 1, 2], [3, 4, 5]];
    const COMBINED: [[u32; 3]; 2] = [[0, 1, 2], [1, 3, 2]];

    unsafe fn fixture(device: &mut TestDevice, wide: bool, separate: bool) -> Interface {
        let mut raw = null_mut();
        assert_eq!(
            D3DXCreateMeshFVF(2, 6, 0x110 | u32::from(wide), 0x12, device.ptr(), &mut raw),
            S_OK
        );
        let owner = Interface::adopt(raw).unwrap();
        let mesh = Mesh(raw);
        // Displaced by less than the default adjacency epsilon. The XMM1
        // bridge must receive that epsilon for the two edges to coincide.
        let vertices: [[f32; 6]; 6] = [
            [0., 1., 0., 0., 0., 1.],
            [1., 1., 0., 0., 0., 1.],
            [0., 0., 0., 0., 0., 1.],
            [1. + f32::EPSILON, 1., 0., 0., 0.5, 0.5],
            [1., 0., 0., 0., 0., 1.],
            [0., 5.0e-7, 0., 0.2, 0.4, 0.4],
        ];
        mesh.with_buffer(BASE_LOCK_VERTEX, 0, |ptr| {
            ptr.cast::<[[f32; 6]; 6]>().write_unaligned(vertices);
            Ok(())
        })
        .unwrap();
        mesh.with_buffer(BASE_LOCK_INDEX, 0, |ptr| {
            if wide {
                ptr.cast::<[[u32; 3]; 2]>().write_unaligned(ORIGINAL)
            } else {
                ptr.cast::<[[u16; 3]; 2]>()
                    .write_unaligned(ORIGINAL.map(|f| f.map(|v| v as u16)))
            }
            Ok(())
        })
        .unwrap();
        mesh.with_buffer(24, 0, |ptr| {
            ptr.cast::<[u32; 2]>()
                .write_unaligned([0, u32::from(separate)]);
            Ok(())
        })
        .unwrap();
        owner
    }

    unsafe fn triangles(mesh: Mesh, wide: bool) -> Vec<[u32; 3]> {
        let count = mesh.get(5).unwrap();
        mesh.with_buffer(BASE_LOCK_INDEX, 0x10, |p| {
            read_triangles(p.cast(), 2, count, wide)
        })
        .unwrap()
    }

    #[test]
    fn shared_edges_compact_and_return_unaligned_adjacency_and_owned_remaps() {
        unsafe {
            for wide in [false, true] {
                let mut device = TestDevice::new();
                let owner = fixture(&mut device, wide, false);
                let mesh = Mesh(owner.ptr());
                let mut out = [0xcdu8; 42];
                let adj = out.as_mut_ptr().add(1).cast::<u32>();
                let faces = adj.add(6);
                let remap = faces.add(2).cast::<Object>();
                assert_eq!(
                    D3DXWeldVertices(mesh.0, ALL, null(), null(), adj, faces, remap),
                    S_OK
                );
                assert_eq!(mesh.get(5), Ok(4));
                assert_eq!(triangles(mesh, wide), COMBINED);
                assert_eq!(adj.cast::<[u32; 6]>().read_unaligned(), ADJ);
                assert_eq!(faces.cast::<[u32; 2]>().read_unaligned(), [0, 1]);
                assert_eq!((out[0], out[41]), (0xcd, 0xcd));
                let blob = remap.read_unaligned();
                assert_eq!(crate::com::com_call_slot_raw(blob, 4, &[]), Some(24));
                let data = crate::com::com_call_slot_raw(blob, 3, &[]).unwrap() as *const [u32; 6];
                assert_eq!(data.read_unaligned(), [0, 1, 2, 4, UNUSED, UNUSED]);
                assert_eq!(crate::com::com_call_release(blob), 0);
                drop(owner);
                assert_eq!((device.refs(), device.live.get()), (1, 0));
            }
        }
    }

    #[test]
    fn partial_matches_snap_independent_attributes_and_honor_preservation_flags() {
        unsafe {
            for (flags, threshold, separate, expected, count) in [
                (0, 0.499999, false, ORIGINAL, 6),
                (PARTIAL, 0.5, false, [[0, 1, 2], [1, 3, 4]], 5),
                (PARTIAL, 0.6, false, COMBINED, 4),
                (PARTIAL | KEEP, 0.6, false, ORIGINAL, 6),
                (PARTIAL, 0.6, true, ORIGINAL, 6),
                (PARTIAL | NO_SPLIT, 0.6, true, COMBINED, 4),
                (ALL, 0., true, ORIGINAL, 6),
                (ALL | NO_SPLIT, 0., true, COMBINED, 4),
            ] {
                let mut device = TestDevice::new();
                let owner = fixture(&mut device, false, separate);
                let mesh = Mesh(owner.ptr());
                let mut eps = [DEFAULT_EPSILON; 17];
                eps[2] = threshold;
                let mut bytes = [0xccu8; 69];
                let e = bytes.as_mut_ptr().add(1).cast::<Epsilons>();
                e.write_unaligned(eps);
                let mut neighbors = ADJ;
                assert_eq!(
                    D3DXWeldVertices(
                        mesh.0,
                        flags,
                        e,
                        neighbors.as_ptr(),
                        neighbors.as_mut_ptr(),
                        null_mut(),
                        null_mut()
                    ),
                    S_OK
                );
                assert_eq!(neighbors, ADJ);
                assert_eq!(mesh.get(5), Ok(count));
                assert_eq!(triangles(mesh, false), expected);
                if count == 6 && flags & ALL == 0 {
                    mesh.with_buffer(BASE_LOCK_VERTEX, 0x10, |p| {
                        let data = p.cast::<[[f32; 6]; 6]>().read_unaligned();
                        assert_eq!(data[3][..3], data[1][..3]);
                        assert_eq!(data[5][..3], data[2][..3]);
                        assert_eq!(data[3] == data[1], threshold >= 0.5);
                        assert_eq!(data[5] == data[2], threshold >= 0.6);
                        Ok(())
                    })
                    .unwrap();
                }
            }
        }
    }

    #[test]
    fn thresholds_are_in_declared_units_for_float_packed_and_normalized_elements() {
        for (ty, a, b, epsilon) in [
            (0, 0u32, 0.5f32.to_bits(), 0.5),
            (4, 0x10101010, 0x11111111, 1. / 255.),
            (5, 0x00100010, 0x02120212, 2.),
            (6, 0x7fff0000, 0x80000000, 65535.),
            (8, 0, 254, 254. / 255.),
            (9, 0, 32766, 32766. / 32767.),
            (11, 0, 65534, 65534. / 65535.),
            (13, 0, 1022, 1022.),
            (14, 0, 510, 510. / 511.),
            (15, 0, 0x3800, 0.5),
        ] {
            let attr = Element {
                elem_type: ty,
                usage: 5,
                usage_index: 10,
                ..Element::default()
            };
            let mut values = [0.; 17];
            values[13] = epsilon;
            let a = a.to_le_bytes();
            let b = b.to_le_bytes();
            assert!(
                Field::new(&attr, &values).unwrap().matches(&a, &b).unwrap(),
                "type {ty}"
            );
            values[13] *= 0.999;
            assert!(
                !Field::new(&attr, &values).unwrap().matches(&a, &b).unwrap(),
                "type {ty}"
            );
        }
        let values = std::array::from_fn(|i| i as f32);
        for (usage, index, field) in [
            (1, 0, 1),
            (3, 0, 2),
            (4, 0, 3),
            (10, 1, 4),
            (10, 0, 5),
            (5, 0, 6),
            (5, 7, 13),
            (6, 0, 14),
            (7, 0, 15),
            (8, 0, 16),
        ] {
            assert_eq!(
                epsilon(
                    &Element {
                        usage,
                        usage_index: index,
                        ..Element::default()
                    },
                    &values
                ),
                Ok(field as f32)
            );
        }
    }

    #[test]
    fn invalid_requests_and_device_errors_do_not_publish_remaps_or_leak_locks() {
        unsafe {
            let mut device = TestDevice::new();
            let owner = fixture(&mut device, true, false);
            let mesh = Mesh(owner.ptr());
            let mut output = [99u32; 6];
            let mut remap = 1usize as Object;
            let mut invoke = |p, flags, e, adj| {
                D3DXWeldVertices(
                    p,
                    flags,
                    e,
                    adj,
                    output.as_mut_ptr(),
                    null_mut(),
                    &mut remap,
                )
            };
            assert_eq!(invoke(null_mut(), ALL, null(), null()), D3DERR_INVALIDCALL);
            for flags in [KEEP, KEEP | ALL, NO_SPLIT, 0x100] {
                assert_eq!(
                    invoke(mesh.0, flags, null(), ADJ.as_ptr()),
                    D3DERR_INVALIDCALL
                );
            }
            for value in [-1., f32::NAN, f32::INFINITY] {
                assert_eq!(
                    invoke(mesh.0, PARTIAL, &[value; 17], ADJ.as_ptr()),
                    D3DERR_INVALIDCALL
                );
            }
            assert_eq!(
                invoke(mesh.0, ALL, null(), [2u32; 6].as_ptr()),
                D3DERR_INVALIDCALL
            );
            for slot in [11, 12] {
                device.fail.set(slot);
                assert_eq!(invoke(mesh.0, PARTIAL, null(), ADJ.as_ptr()), E_FAIL);
            }
            device.fail.set(27);
            assert_eq!(invoke(mesh.0, PARTIAL, null(), ADJ.as_ptr()), E_FAIL);
            device.fail.set(0);
            assert_eq!(output, [99; 6]);
            assert_eq!(remap, 1usize as Object);
            assert_eq!(triangles(mesh, true), ORIGINAL);
            assert_eq!(
                D3DXWeldVertices(
                    mesh.0,
                    PARTIAL,
                    null(),
                    ADJ.as_ptr(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(mesh.get(5), Ok(6));
            drop(owner);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }
}
