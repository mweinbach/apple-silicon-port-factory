// SPDX-License-Identifier: LGPL-2.1-or-later
//! D3DXCleanMesh. The ABI and flags are in Wine 12.0-rc2 include/d3dx9mesh.h.
//! The cleaning behavior follows the Direct3D 9 D3DXCLEANTYPE reference
//! and Microsoft's description of reciprocal edges and vertex duplication.
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxcleanmesh>
//! <https://github.com/microsoft/DirectXMesh/wiki/Clean>

use super::{
    blob, checked_range as check,
    mesh_cpu::{representative, reserve, Mesh},
    mesh_object::{Interface, MAX_BUFFER},
    mesh_parts::{device, Geometry},
    D3DERR_INVALIDCALL,
};
use crate::types::{E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

const BACKFACING: u32 = 1;
const BOWTIES: u32 = 2;
const BOUNDARY: u32 = u32::MAX;
type Result<T> = std::result::Result<T, HRESULT>;
type Object = *mut c_void;

fn degenerate([a, b, c]: [u32; 3]) -> bool {
    a == b || b == c || a == c
}

// Visit each undirected edge once. A reciprocal adjacency pair associates
// corners in reverse order, even on texture seams with distinct indices.
fn repair(faces: &[[u32; 3]], input: &[[u32; 3]], flags: u32) -> Result<(Vec<[u32; 3]>, usize)> {
    let mut output = reserve(faces.len())?;
    output.resize(faces.len(), [BOUNDARY; 3]);
    let mut removed = 0;
    for (face, row) in input.iter().enumerate() {
        for (edge, &neighbor) in row.iter().enumerate() {
            if neighbor == BOUNDARY {
                continue;
            }
            let other = neighbor as usize;
            let back = input.get(other).ok_or(D3DERR_INVALIDCALL)?;
            if other == face || degenerate(faces[face]) || degenerate(faces[other]) {
                removed += 1;
                continue;
            }
            let Some(reverse) = back.iter().position(|&n| n == face as u32) else {
                removed += 1;
                continue;
            };
            let repeated = row.iter().filter(|&&n| n == neighbor).count() != 1
                || back.iter().filter(|&&n| n == face as u32).count() != 1;
            if repeated {
                // Coincident opposite triangles can report the same neighbor
                // on multiple edges. Cut every such link on both sides.
                if flags & BACKFACING == 0 {
                    return Err(D3DERR_INVALIDCALL);
                }
                removed += 1;
                continue;
            }
            if faces[face][edge] == faces[other][reverse]
                || faces[face][(edge + 1) % 3] == faces[other][(reverse + 1) % 3]
            {
                removed += 1;
                continue;
            }
            output[face][edge] = neighbor;
        }
    }
    Ok((output, removed))
}

// Join the two endpoints of each retained edge by their face-corner IDs.
// Compiling the groups in vertex / fan / corner order keeps the original
// index on the first fan, then appends one copy for each additional fan.
fn split_fans(mesh: &mut Geometry, adjacency: &[[u32; 3]]) -> Result<usize> {
    let corners = mesh
        .faces
        .len()
        .checked_mul(3)
        .filter(|&n| n <= MAX_BUFFER / size_of::<[u32; 3]>())
        .ok_or(E_OUTOFMEMORY)?;
    let mut links = reserve(corners)?;
    links.extend(0..corners as u32);
    for (face, row) in adjacency.iter().enumerate() {
        for (edge, &neighbor) in row.iter().enumerate() {
            if neighbor == BOUNDARY || neighbor as usize <= face {
                continue;
            }
            let other = neighbor as usize;
            let reverse = adjacency[other]
                .iter()
                .position(|&n| n == face as u32)
                .ok_or(D3DERR_INVALIDCALL)?;
            for k in 0..2 {
                let a = representative(&mut links, face * 3 + (edge + k) % 3);
                let b = representative(&mut links, other * 3 + (reverse + 1 - k) % 3);
                links[a.max(b)] = a.min(b) as u32;
            }
        }
    }
    let mut sorted = reserve(corners)?;
    for (face, triangle) in mesh.faces.iter().enumerate() {
        if degenerate(*triangle) {
            continue;
        }
        for (edge, &id) in triangle.iter().enumerate() {
            let corner = face * 3 + edge;
            sorted.push([id, representative(&mut links, corner) as u32, corner as u32]);
        }
    }
    sorted.sort_unstable();
    let stride = mesh.layout.stride;
    let mut copies = 0;
    let mut previous = BOUNDARY;
    for group in sorted.chunk_by(|a, b| a[..2] == b[..2]) {
        let original = group[0][0];
        if previous != original {
            previous = original;
            continue;
        }
        let index = mesh.vertices.len() / stride;
        if mesh.vertices.len() + stride > MAX_BUFFER {
            return Err(E_OUTOFMEMORY);
        }
        if index >= u16::MAX as usize {
            mesh.options |= 1;
        }
        let start = original as usize * stride;
        mesh.vertices
            .try_reserve(stride)
            .map_err(|_| E_OUTOFMEMORY)?;
        mesh.vertices.extend_from_within(start..start + stride);
        copies += 1;
        for &[_, _, corner] in group {
            mesh.faces[corner as usize / 3][corner as usize % 3] = index as u32;
        }
    }
    Ok(copies)
}

struct Outputs {
    mesh: *mut Object,
    adjacency: *mut u32,
    warnings: *mut Object,
}

impl Outputs {
    fn check(&self, faces: usize) -> Result<()> {
        check(self.mesh, 1, true)?;
        check(self.adjacency, faces * 3, true)?;
        if !self.warnings.is_null() {
            check(self.warnings, 1, true)?;
        }
        let spans = [
            (self.mesh as usize, 8),
            (self.adjacency as usize, faces * 12),
            (self.warnings as usize, 8),
        ];
        for (i, &(a, n)) in spans.iter().enumerate() {
            if a != 0
                && spans[..i]
                    .iter()
                    .any(|&(b, m)| b != 0 && a < b.saturating_add(m) && b < a.saturating_add(n))
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        Ok(())
    }
}

unsafe fn clean(flags: u32, mesh: Mesh, adjacency: *const u32, out: Outputs) -> Result<()> {
    if !(1..=3).contains(&flags) || adjacency.is_null() || out.adjacency.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    out.check(1)?;
    let mut geometry = Geometry::read(mesh)?;
    let count = geometry.faces.len();
    out.check(count)?;
    check(adjacency, count * 3, false)?;
    let mut input = reserve(count)?;
    for i in 0..count {
        input.push(adjacency.cast::<[u32; 3]>().add(i).read_unaligned());
    }
    let (neighbors, removed) = repair(&geometry.faces, &input, flags)?;
    let copies = if flags & BOWTIES != 0 {
        split_fans(&mut geometry, &neighbors)?
    } else {
        0
    };
    let result = if copies == 0 {
        // The SDK explicitly returns the same interface when no vertex or
        // index changes are necessary. Transfer a fresh reference.
        Interface::retain(mesh.0)?
    } else {
        geometry.create(device(mesh)?.ptr(), geometry.options)?
    };
    out.check(count)?;
    if !out.warnings.is_null() {
        let msg = if copies == 0 && removed == 0 {
            null_mut()
        } else {
            blob::error(&format!("D3DXCleanMesh removed {removed} adjacency links and duplicated {copies} vertices.\r\n"))
        };
        out.warnings.write_unaligned(msg);
    }
    std::ptr::copy_nonoverlapping(
        neighbors.as_ptr().cast::<u8>(),
        out.adjacency.cast(),
        count * 12,
    );
    out.mesh.write_unaligned(result.into_raw());
    Ok(())
}

pub unsafe extern "win64" fn D3DXCleanMesh(
    flags: u32,
    mesh: Object,
    adjacency: *const u32,
    mesh_out: *mut Object,
    adjacency_out: *mut u32,
    warnings: *mut Object,
) -> HRESULT {
    clean(
        flags,
        Mesh(mesh),
        adjacency,
        Outputs {
            mesh: mesh_out,
            adjacency: adjacency_out,
            warnings,
        },
    )
    .err()
    .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::{mesh::Layout, mesh_object::tests::TestDevice};
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw};
    use crate::types::E_FAIL;
    use std::ptr::null;

    fn geometry(faces: &[[u32; 3]], wide: bool) -> Geometry {
        let mut vertices = Vec::new();
        for i in 0u32..8 {
            for component in [i as f32, 2., 3., 0.25, 0.75] {
                vertices.extend_from_slice(&component.to_le_bytes());
            }
        }
        Geometry {
            layout: unsafe { Layout::from_fvf(0x102).unwrap() },
            vertices,
            faces: faces.to_vec(),
            attributes: (0..faces.len() as u32).map(|i| 7 + i).collect(),
            options: 0x220 | u32::from(wide),
        }
    }

    #[test]
    fn typed_clean_mesh_registration_and_bad_handles() {
        type Clean = unsafe extern "win64" fn(
            u32,
            Object,
            *const u32,
            *mut Object,
            *mut u32,
            *mut Object,
        ) -> HRESULT;
        for v in [24, 36, 43] {
            unsafe {
                let name = format!("d3dx9_{v}.dll");
                let clean: Clean =
                    std::mem::transmute(crate::lookup(&name, "D3DXCleanMesh").unwrap());
                let mut output = 1usize as Object;
                assert_eq!(
                    clean(3, null_mut(), null(), &mut output, null_mut(), null_mut()),
                    D3DERR_INVALIDCALL
                );
                assert_eq!(output as usize, 1);
            }
        }
    }

    #[test]
    fn disconnected_fans_split_without_changing_connected_edges_or_other_vertices() {
        let mut geometry = geometry(
            &[[0, 1, 2], [1, 0, 3], [0, 4, 5], [0, 5, 6], [0, 7, 2]],
            false,
        );
        let boundary = BOUNDARY;
        let adj = [
            [1, boundary, boundary],
            [0, boundary, boundary],
            [boundary, boundary, 3],
            [2, boundary, boundary],
            [boundary; 3],
        ];
        let (neighbors, removed) = repair(&geometry.faces, &adj, 3).unwrap();
        assert_eq!((neighbors.as_slice(), removed), (adj.as_slice(), 0));
        assert_eq!(split_fans(&mut geometry, &neighbors), Ok(3));
        assert_eq!(
            geometry.faces,
            [[0, 1, 2], [1, 0, 3], [8, 4, 5], [8, 5, 6], [9, 7, 10]]
        );
        assert_eq!(geometry.vertices.len(), 220);
        assert_eq!(&geometry.vertices[..20], &geometry.vertices[160..180]);
        assert_eq!(&geometry.vertices[..20], &geometry.vertices[180..200]);
        assert_eq!(&geometry.vertices[40..60], &geometry.vertices[200..220]);
    }

    #[test]
    fn discard_ambiguous_links_and_preserve_only_reciprocal_nonzero_edges() {
        let faces = [[0, 1, 2], [2, 1, 0], [1, 3, 2], [2, 2, 4]];
        let input = [
            [1, 1, 1],
            [0, 0, 0],
            [0, 3, BOUNDARY],
            [2, BOUNDARY, BOUNDARY],
        ];
        let (data, removed) = repair(&faces, &input, BACKFACING).unwrap();
        assert_eq!(removed, 9);
        assert_eq!(data, [[BOUNDARY; 3]; 4]);
        assert_eq!(repair(&faces, &input, BOWTIES), Err(D3DERR_INVALIDCALL));
        let mut invalid = input;
        invalid[1][0] = 4;
        assert_eq!(repair(&faces, &invalid, 3), Err(D3DERR_INVALIDCALL));
    }

    #[test]
    fn same_interface_retained_or_new_mesh_published_only_after_device_success() {
        unsafe {
            let mut device = TestDevice::new();
            for wide in [false, true] {
                let src = geometry(&[[0, 1, 2], [1, 0, 3], [0, 4, 5]], wide);
                let object = src.create(device.ptr(), src.options).unwrap();
                let raw = object.ptr();
                let original = [
                    1, BOUNDARY, BOUNDARY, 0, BOUNDARY, BOUNDARY, BOUNDARY, BOUNDARY, BOUNDARY,
                ];
                let mut buf = [0xffu8; 38];
                let adj = buf.as_mut_ptr().add(1).cast::<u32>();
                adj.cast::<[u32; 9]>().write_unaligned(original);
                let mut out = null_mut();
                let mut warnings = 1usize as Object;
                assert_eq!(
                    D3DXCleanMesh(1, raw, adj, &mut out, adj, &mut warnings),
                    S_OK
                );
                assert_eq!(out, raw);
                assert!(warnings.is_null());
                assert_eq!(com_call_release(out), 1);
                assert_eq!(adj.cast::<[u32; 9]>().read_unaligned(), original);
                out = 1usize as Object;
                device.fail.set(27);
                assert_eq!(
                    D3DXCleanMesh(3, raw, adj, &mut out, adj, &mut warnings),
                    E_FAIL
                );
                assert_eq!(out as usize, 1);
                assert!(warnings.is_null());
                assert_eq!((device.live.get(), device.refs()), (3, 2));
                device.fail.set(0);
                assert_eq!(
                    D3DXCleanMesh(3, raw, adj, &mut out, adj, &mut warnings),
                    S_OK
                );
                assert_ne!(out, raw);
                let new = Geometry::read(Mesh(out)).unwrap();
                assert_eq!(new.faces, [[0, 1, 2], [1, 0, 3], [8, 4, 5]]);
                assert_eq!(new.attributes, src.attributes);
                assert_eq!(new.options, src.options);
                assert_eq!(&new.vertices[..160], &src.vertices);
                assert_eq!(&new.vertices[160..], &src.vertices[..20]);
                assert_eq!(adj.cast::<[u32; 9]>().read_unaligned(), original);
                assert_eq!((buf[0], buf[37]), (0xff, 0xff));
                assert_eq!(Mesh(raw).get(5), Ok(8));
                let text = com_call_slot_raw(warnings, 3, &[]).unwrap() as *const u8;
                let size = com_call_slot_raw(warnings, 4, &[]).unwrap() as usize;
                assert!(size > 10 && size < 256);
                assert_eq!(text.add(size - 1).read(), 0);
                assert_eq!(com_call_release(warnings), 0);
                assert_eq!(com_call_release(out), 0);
                drop(object);
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
        }
    }
}
