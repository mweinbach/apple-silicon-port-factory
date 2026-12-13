// SPDX-License-Identifier: LGPL-2.1-or-later
//! CPU triangle strips for an attribute-sorted ID3DXBaseMesh. ABI from
//! Wine 12.0-rc2 include/d3dx9mesh.h and dlls/d3dx9_43/d3dx9_43.spec.
//! The pinned Wine functions do not construct strips. Follow Microsoft
//! Direct3D 9 "Triangle Strips", D3DXConvertMeshSubsetToSingleStrip and
//! D3DXConvertMeshSubsetToStrips for winding, flags and length units.

use super::adjacency;
use super::mesh_cpu::{read_triangles, reserve, Mesh, BASE_LOCK_INDEX};
use super::mesh_object::{Interface, MAX_BUFFER};
use super::{blob, checked_range, D3DERR_INVALIDCALL};
use crate::types::{E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;
const INDEX32: u32 = 1;
const IB_SYSTEMMEM: u32 = 0x100;
const IB_MANAGED: u32 = 0x200;
const IB_DYNAMIC: u32 = 0x800;
const READONLY: u32 = 0x10;

#[derive(Clone, Copy)]
struct Step {
    face: usize,
    edge: usize,
    odd: bool,
}

struct Graph<'a> {
    faces: &'a [[u32; 3]],
    adjacent: Vec<u32>,
    used: Vec<bool>,
}

fn collapsed([a, b, c]: [u32; 3]) -> bool {
    a == b || b == c || c == a
}

impl Graph<'_> {
    // An even strip triangle a,b,c is followed by b,d,c. Look for c,b
    // (the reverse of the exit edge) and append d. The next exit edge
    // switches sides every step. Never join across a normal or UV seam.
    fn next(&self, current: Step) -> Option<(Step, u32)> {
        let face = self.adjacent[current.face * 3 + current.edge] as usize;
        let &next = self.faces.get(face)?;
        let previous = self.faces[current.face];
        if self.used[face] || collapsed(next) || collapsed(previous) {
            return None;
        }
        let a = previous[current.edge];
        let b = previous[(current.edge + 1) % 3];
        let shared = (0..3).find(|&i| next[i] == b && next[(i + 1) % 3] == a)?;
        let edge = (shared + if current.odd { 1 } else { 2 }) % 3;
        Some((
            Step {
                face,
                edge,
                odd: !current.odd,
            },
            next[(shared + 2) % 3],
        ))
    }

    fn start(&self, face: usize) -> Step {
        // A cyclic rotation preserves winding. Compare a bounded prefix
        // of each rotation so large grids and closed rings stay linear.
        let mut best = Step {
            face,
            edge: 1,
            odd: false,
        };
        let mut longest = 0;
        for edge in [1, 2, 0] {
            let candidate = Step {
                face,
                edge,
                odd: false,
            };
            let mut current = candidate;
            let mut path = [0; 16];
            let mut length = 0;
            while length < path.len() && !path[..length].contains(&current.face) {
                path[length] = current.face;
                length += 1;
                let Some((next, _)) = self.next(current) else {
                    break;
                };
                current = next;
            }
            if length > longest {
                best = candidate;
                longest = length;
            }
        }
        best
    }
}

struct Strips {
    indices: Vec<u32>,
    lengths: Vec<u8>,
}

impl Strips {
    fn append(&mut self, values: &[u32]) -> Hr<()> {
        if self.indices.len() + values.len() > MAX_BUFFER / size_of::<u32>() {
            return Err(E_OUTOFMEMORY);
        }
        self.indices
            .try_reserve(values.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        self.indices.extend_from_slice(values);
        Ok(())
    }

    fn build(faces: &[[u32; 3]], vertices: u32, single: bool) -> Hr<Self> {
        let adjacent = adjacency::by_index(vertices as usize, faces)?;
        let mut used = reserve(faces.len())?;
        used.resize(faces.len(), false);
        let mut graph = Graph {
            faces,
            adjacent,
            used,
        };
        let mut result = Self {
            indices: reserve(faces.len() + 2)?,
            lengths: Vec::new(),
        };
        // Start with isolated triangles and boundary faces before trying
        // interiors. Use the original degree, independent of traversal.
        for degree in 0..=3 {
            for (id, &triangle) in faces.iter().enumerate() {
                if graph.used[id]
                    || graph.adjacent[3 * id..3 * id + 3]
                        .iter()
                        .filter(|&&f| f != u32::MAX)
                        .count()
                        != degree
                {
                    continue;
                }
                let mut step = graph.start(id);
                let start = triangle[(step.edge + 2) % 3];
                if single {
                    if let Some(&last) = result.indices.last() {
                        // Repeating the last and first indices leaves only
                        // zero-area bridge triangles. A third duplicate
                        // resets winding when the previous count was odd.
                        if result.indices.len() % 2 == 1 {
                            result.append(&[last])?;
                        }
                        result.append(&[last, start])?;
                    }
                }
                let first = result.indices.len();
                result.append(&[start, triangle[step.edge], triangle[(step.edge + 1) % 3]])?;
                graph.used[id] = true;
                while let Some((next, vertex)) = graph.next(step) {
                    result.append(&[vertex])?;
                    graph.used[next.face] = true;
                    step = next;
                }
                if !single {
                    // The ID3DXBuffer stores a DWORD triangle count per
                    // strip. Only the separate index count includes seeds.
                    let triangles = (result.indices.len() - first - 2) as u32;
                    result.lengths.try_reserve(4).map_err(|_| E_OUTOFMEMORY)?;
                    result.lengths.extend_from_slice(&triangles.to_le_bytes());
                }
            }
        }
        Ok(result)
    }

    fn bytes(&self, wide: bool) -> Hr<Vec<u8>> {
        let stride = if wide { 4 } else { 2 };
        let mut bytes = reserve(self.indices.len() * stride)?;
        for &index in &self.indices {
            if wide {
                bytes.extend_from_slice(&index.to_le_bytes());
            } else {
                let narrow = u16::try_from(index).map_err(|_| D3DERR_INVALIDCALL)?;
                bytes.extend_from_slice(&narrow.to_le_bytes());
            }
        }
        Ok(bytes)
    }
}

// The documented D3DXMESHOPT_ATTRSORT precondition gives each attribute
// a contiguous range of faces. Read only that range, with unaligned loads.
unsafe fn subset(mesh: Mesh, attribute: u32, wide: bool, vertices: u32) -> Hr<Vec<[u32; 3]>> {
    let faces = mesh.get(4)?;
    let table = mesh.attribute_table(faces)?;
    let mut rows = table.iter().filter(|row| row[0] == attribute);
    let first = rows.next().ok_or(D3DERR_INVALIDCALL)?;
    let begin = first[1];
    let mut end = begin;
    for &[_, start, n, vertex, v_count] in std::iter::once(first).chain(rows) {
        if n == 0 || start != end || vertex.checked_add(v_count).is_none_or(|v| v > vertices) {
            return Err(D3DERR_INVALIDCALL);
        }
        end = start
            .checked_add(n)
            .filter(|&v| v <= faces)
            .ok_or(D3DERR_INVALIDCALL)?;
    }
    let size = if wide { 12 } else { 6 };
    if end as usize * size > MAX_BUFFER
        || (end - begin) as usize > MAX_BUFFER / size_of::<[u32; 3]>()
    {
        return Err(E_OUTOFMEMORY);
    }
    mesh.with_buffer(BASE_LOCK_INDEX, READONLY, |data| {
        checked_range(data, end as usize * size, false)?;
        read_triangles(
            data.add(begin as usize * size).cast(),
            end - begin,
            vertices,
            wide,
        )
    })
}

#[derive(Clone, Copy)]
struct Outputs {
    index: *mut Object,
    count: *mut u32,
    strips: Option<(*mut Object, *mut u32)>,
}

impl Outputs {
    fn check(self) -> Hr<()> {
        let mut spans = [
            (self.index as usize, size_of::<Object>()),
            (self.count as usize, 4),
            (0, 0),
            (0, 0),
        ];
        let n = if let Some((lengths, count)) = self.strips {
            spans[2] = (lengths as usize, size_of::<Object>());
            spans[3] = (count as usize, 4);
            4
        } else {
            2
        };
        // Aliased outputs would overwrite a returned COM reference.
        spans[..n].sort_unstable();
        let mut end = 0;
        for &(start, len) in &spans[..n] {
            if start < end {
                return Err(D3DERR_INVALIDCALL);
            }
            checked_range(start as *const u8, len, true)?;
            end = start.checked_add(len).ok_or(D3DERR_INVALIDCALL)?;
        }
        Ok(())
    }
}

unsafe fn convert(mesh: Mesh, attribute: u32, options: u32, out: Outputs) -> Hr<()> {
    out.check()?;
    // IBOptions cannot override the input index format. Other D3DXMESH
    // usage bits are mapped by the same code as D3DXCreateMesh.
    if options & (0xfffe_3000 | INDEX32) != 0
        || (options & IB_MANAGED != 0 && options & (IB_SYSTEMMEM | IB_DYNAMIC) != 0)
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let width = mesh.get(9)? & INDEX32;
    let vertices = mesh.get(5)?;
    let triangles = subset(mesh, attribute, width != 0, vertices)?;
    let strips = Strips::build(&triangles, vertices, out.strips.is_none())?;
    let bytes = strips.bytes(width != 0)?;
    let buffer = {
        let mut raw = null_mut();
        mesh.request(10, addr_of_mut!(raw) as u64, 0)?;
        let device = Interface::adopt(raw)?;
        let output = device.create_buffer(true, bytes.len(), options | width, 0)?;
        output.fill(&bytes)?;
        output
    };
    // No output is visible until all locks and device callbacks, including
    // Release on the temporary device reference, have completed.
    out.check()?;
    if let Some((lengths, count)) = out.strips {
        let n = (strips.lengths.len() / 4) as u32;
        lengths.write_unaligned(blob::new(strips.lengths));
        count.write_unaligned(n);
    }
    out.index.write_unaligned(buffer.into_raw());
    out.count.write_unaligned(strips.indices.len() as u32);
    Ok(())
}

pub unsafe extern "win64" fn D3DXConvertMeshSubsetToSingleStrip(
    mesh: *mut c_void,
    attribute: u32,
    options: u32,
    index: *mut *mut c_void,
    count: *mut u32,
) -> HRESULT {
    convert(
        Mesh(mesh),
        attribute,
        options,
        Outputs {
            index,
            count,
            strips: None,
        },
    )
    .err()
    .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DXConvertMeshSubsetToStrips(
    mesh: *mut c_void,
    attribute: u32,
    options: u32,
    index: *mut *mut c_void,
    count: *mut u32,
    lengths: *mut *mut c_void,
    strip_count: *mut u32,
) -> HRESULT {
    convert(
        Mesh(mesh),
        attribute,
        options,
        Outputs {
            index,
            count,
            strips: Some((lengths, strip_count)),
        },
    )
    .err()
    .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::{mesh_object::tests::TestDevice, D3DXCreateMeshFVF};
    use super::*;
    use crate::types::E_FAIL;

    // Compare triangles up to cyclic rotation only. Reversed winding,
    // missing faces and accidental connector triangles must all be caught.
    fn canonical([a, b, c]: [u32; 3]) -> [u32; 3] {
        [a, b, c].min([b, c, a]).min([c, a, b])
    }

    fn unpack(indices: &[u32]) -> Vec<[u32; 3]> {
        indices
            .windows(3)
            .enumerate()
            .filter_map(|(i, f)| {
                let triangle = if i % 2 == 0 {
                    [f[0], f[1], f[2]]
                } else {
                    [f[0], f[2], f[1]]
                };
                (!collapsed(triangle)).then(|| canonical(triangle))
            })
            .collect()
    }

    fn verify(faces: &[[u32; 3]], indices: &[u32], lengths: &[u32]) {
        let mut actual = Vec::new();
        let mut cursor = 0;
        for &length in lengths {
            let end = cursor + length as usize + 2;
            actual.extend(unpack(&indices[cursor..end]));
            cursor = end;
        }
        assert_eq!(cursor, indices.len());
        let mut expected = faces
            .iter()
            .copied()
            .filter(|&f| !collapsed(f))
            .map(canonical)
            .collect::<Vec<_>>();
        expected.sort_unstable();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }

    #[test]
    fn alternating_winding_and_degenerate_bridges_preserve_oriented_triangles() {
        let chain = [
            [0, 1, 2],
            [1, 3, 2],
            [2, 3, 4],
            [3, 5, 4],
            [4, 5, 6],
            [5, 7, 6],
        ];
        let compact = Strips::build(&chain, 8, false).unwrap();
        assert_eq!(compact.indices, [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(compact.lengths, 6u32.to_le_bytes());
        for n in 1..=chain.len() {
            let mut faces = chain[..n].to_vec();
            faces.extend([[10, 11, 12], [15, 16, 17], [16, 18, 17], [8, 8, 8]]);
            for single in [true, false] {
                let strips = Strips::build(&faces, 19, single).unwrap();
                if single {
                    assert!(strips.lengths.is_empty());
                    verify(&faces, &strips.indices, &[strips.indices.len() as u32 - 2]);
                } else {
                    let lengths = strips
                        .lengths
                        .chunks_exact(4)
                        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
                        .collect::<Vec<_>>();
                    assert_eq!(lengths.iter().sum::<u32>() as usize, faces.len());
                    verify(&faces, &strips.indices, &lengths);
                }
            }
        }
    }

    #[test]
    fn rotated_faces_nonmanifold_edges_and_closed_loops_never_consume_a_face_twice() {
        for faces in [
            [[2, 0, 1], [1, 3, 2], [3, 4, 2], [4, 3, 5]],
            [[0, 1, 2], [1, 0, 3], [1, 0, 4], [0, 1, 5]],
            [[0, 1, 2], [0, 3, 1], [1, 3, 2], [0, 2, 3]],
            [[1, 0, 2], [1, 0, 2], [2, 0, 1], [2, 0, 1]],
        ] {
            let strip = Strips::build(&faces, 6, true).unwrap();
            verify(&faces, &strip.indices, &[strip.indices.len() as u32 - 2]);
        }
        assert!(matches!(
            Strips::build(&[[1, 2, 3]], 3, false),
            Err(D3DERR_INVALIDCALL)
        ));
        assert!(matches!(
            Strips::build(&[], 1, false),
            Err(D3DERR_INVALIDCALL)
        ));
    }

    unsafe fn fixture(device: &mut TestDevice, wide: bool) -> (Interface, [[u32; 3]; 3]) {
        let n = if wide { 65_536 } else { 4 };
        let mut raw = null_mut();
        assert_eq!(
            D3DXCreateMeshFVF(4, n + 3, 0x110 | u32::from(wide), 2, device.ptr(), &mut raw),
            S_OK
        );
        let object = Interface::adopt(raw).unwrap();
        let faces = [[0, 1, 2], [2, 1, 3], [n, n + 1, n + 2]];
        Mesh(raw)
            .with_buffer(BASE_LOCK_INDEX, 0, |data| {
                for (i, face) in [[0, 1, n]].into_iter().chain(faces).enumerate() {
                    if wide {
                        data.cast::<[u32; 3]>().add(i).write_unaligned(face);
                    } else {
                        data.cast::<[u16; 3]>()
                            .add(i)
                            .write_unaligned(face.map(|x| x as u16));
                    }
                }
                Ok(())
            })
            .unwrap();
        let table = [[2u32, 0, 1, 0, n + 1], [7, 1, 3, 0, n + 3]];
        Mesh(raw).request(28, table.as_ptr() as u64, 2).unwrap();
        (object, faces)
    }

    unsafe fn readback(buffer: Object, n: u32, wide: bool) -> Vec<u32> {
        let object = Interface::adopt(buffer).unwrap();
        let mut data = null_mut::<u8>();
        object
            .request(11, [0, 0, addr_of_mut!(data) as u64, READONLY as u64])
            .unwrap();
        let result = (0..n as usize)
            .map(|i| {
                if wide {
                    data.cast::<u32>().add(i).read_unaligned()
                } else {
                    u32::from(data.cast::<u16>().add(i).read_unaligned())
                }
            })
            .collect();
        object.request(12, []).unwrap();
        result
    }

    #[test]
    fn result_buffer_inherits_index_width_and_subset_lengths_count_triangles() {
        unsafe {
            for wide in [false, true] {
                let mut device = TestDevice::new();
                let (mesh, faces) = fixture(&mut device, wide);
                let mut storage = [0xccu8; 26];
                let index = storage.as_mut_ptr().add(1).cast::<Object>();
                let count = index.add(1).cast::<u32>();
                let lengths = count.add(1).cast::<Object>();
                let num = lengths.add(1).cast::<u32>();
                let stride = if wide { 4 } else { 2 };
                let format = if wide { 102 } else { 101 };
                assert_eq!(
                    D3DXConvertMeshSubsetToStrips(
                        mesh.ptr(),
                        7,
                        IB_MANAGED | 0x400,
                        index,
                        count,
                        lengths,
                        num
                    ),
                    S_OK
                );
                assert_eq!(device.index.get(), [7 * stride, 8, format, 1]);
                assert_eq!((device.refs(), device.live.get()), (2, 4));
                assert_eq!((count.read_unaligned(), num.read_unaligned()), (7, 2));
                let blob = lengths.read_unaligned();
                let size = crate::com::com_call_slot_raw(blob, 4, &[]).unwrap();
                let data = crate::com::com_call_slot_raw(blob, 3, &[]).unwrap() as *const [u32; 2];
                assert_eq!(size, 8);
                let strip_lengths = data.read_unaligned();
                assert_eq!(strip_lengths, [1, 2]);
                assert_eq!(crate::com::com_call_release(blob), 0);
                let result = readback(index.read_unaligned(), count.read_unaligned(), wide);
                verify(&faces, &result, &strip_lengths);
                assert_eq!(device.live.get(), 3);
                assert_eq!(
                    D3DXConvertMeshSubsetToSingleStrip(mesh.ptr(), 7, IB_SYSTEMMEM, index, count),
                    S_OK
                );
                let n = count.read_unaligned();
                assert_eq!(device.index.get(), [n * stride, 0, format, 2]);
                let result = readback(index.read_unaligned(), n, wide);
                verify(&faces, &result, &[n - 2]);
                assert_eq!((storage[0], storage[25]), (0xcc, 0xcc));
                drop(mesh);
                assert_eq!((device.refs(), device.live.get()), (1, 0));
            }
        }
    }

    #[test]
    fn invalid_ranges_flags_outputs_and_callbacks_leave_no_partial_result() {
        unsafe {
            let mut device = TestDevice::new();
            let (source, _) = fixture(&mut device, false);
            let mesh = source.ptr();
            let mut out = 3usize as Object;
            let mut lengths = 5usize as Object;
            let mut n = 13;
            let mut m = 17;
            for flags in [
                INDEX32,
                IB_MANAGED | IB_SYSTEMMEM,
                IB_MANAGED | IB_DYNAMIC,
                0x80000000,
            ] {
                assert_eq!(
                    D3DXConvertMeshSubsetToSingleStrip(mesh, 7, flags, &mut out, &mut n),
                    D3DERR_INVALIDCALL
                );
            }
            assert_eq!(
                D3DXConvertMeshSubsetToSingleStrip(null_mut(), 7, 0, &mut out, &mut n),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXConvertMeshSubsetToSingleStrip(mesh, 4, 0, &mut out, &mut n),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXConvertMeshSubsetToSingleStrip(mesh, 7, 0, &mut out, null_mut()),
                D3DERR_INVALIDCALL
            );
            let alias = addr_of_mut!(out);
            assert_eq!(
                D3DXConvertMeshSubsetToStrips(mesh, 7, 0, alias, &mut n, alias, &mut m),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXConvertMeshSubsetToStrips(mesh, 7, 0, &mut out, &mut n, null_mut(), &mut m),
                D3DERR_INVALIDCALL
            );
            for (slot, hr) in [
                (11, E_FAIL),
                (12, E_FAIL),
                (111, D3DERR_INVALIDCALL),
                (27, E_FAIL),
            ] {
                device.fail.set(slot);
                assert_eq!(
                    D3DXConvertMeshSubsetToStrips(
                        mesh,
                        7,
                        0,
                        &mut out,
                        &mut n,
                        &mut lengths,
                        &mut m
                    ),
                    hr
                );
                assert_eq!((device.refs(), device.live.get()), (2, 3));
            }
            device.fail.set(0);
            for table in [
                [7u32, 0, 0, 0, 7],
                [7, 3, 2, 0, 7],
                [7, 0, 1, 5, 3],
                [7, u32::MAX, 1, 0, 7],
            ] {
                Mesh(mesh).request(28, table.as_ptr() as u64, 1).unwrap();
                assert_eq!(
                    D3DXConvertMeshSubsetToStrips(
                        mesh,
                        7,
                        0,
                        &mut out,
                        &mut n,
                        &mut lengths,
                        &mut m
                    ),
                    D3DERR_INVALIDCALL
                );
            }
            Mesh(mesh).request(28, 0, 0).unwrap();
            assert_eq!(
                D3DXConvertMeshSubsetToSingleStrip(mesh, 7, 0, &mut out, &mut n),
                D3DERR_INVALIDCALL
            );
            assert_eq!((out as usize, n, lengths as usize, m), (3, 13, 5, 17));
            drop(source);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }
}
