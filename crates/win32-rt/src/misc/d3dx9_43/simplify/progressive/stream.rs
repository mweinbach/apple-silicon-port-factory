// SPDX-License-Identifier: LGPL-2.1-or-later
// PMInfo and PMAttributeRange from Wine include/d3dx9mesh.h
// (C) 2009 David Adam, 2010 Tony Wasserka. See LICENSE-LGPL-2.1.
//! XOF persistence for the zero-split case. PMVSplitRecord's direction
//! codes are private to D3DX. Do not replace a saved split hierarchy by a
//! fresh approximation from the base mesh.

use super::super::super::{checked_method, xfile, xmesh, xsave};
use super::*;
use crate::types::E_FAIL;
use std::ptr::addr_of_mut;

const PM_INFO: Guid = guid("b6c3e656-ec8b-4b92-9b62-681659522947");
const LIMIT: usize = 64 * 1024 * 1024;

unsafe fn transfer(stream: Object, slot: usize, ptr: *mut u8, n: usize) -> Hr<(usize, HRESULT)> {
    let entry = checked_method(stream, slot)?;
    let mut actual = 0u32;
    let result = crate::call_guest8(
        entry,
        stream as u64,
        ptr as u64,
        n as u64,
        addr_of_mut!(actual) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    succeed(result)?;
    if actual as usize > n {
        return Err(E_FAIL);
    }
    Ok((actual as usize, result))
}

unsafe fn read_all(stream: Object) -> Hr<Vec<u8>> {
    let mut result = Vec::new();
    let mut chunk = [0; 16384];
    // A stream can signal EOF with S_FALSE and a nonempty last block.
    // Count calls independently to avoid unbounded one-byte progress.
    for _ in 0..65536 {
        let (n, hr) = transfer(stream, 3, chunk.as_mut_ptr(), chunk.len())?;
        if result.len() + n > LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        result.try_reserve(n).map_err(|_| E_OUTOFMEMORY)?;
        result.extend_from_slice(&chunk[..n]);
        if hr != S_OK || n == 0 {
            return Ok(result);
        }
    }
    Err(E_FAIL)
}

fn metadata(g: &Geometry) -> Hr<[u32; 12]> {
    if g.attributes.iter().any(|&id| id != 0) {
        log::warn!("ID3DXPMesh stream requires a single attribute range");
        return Err(E_NOTIMPL);
    }
    let nv = g.vertices.len() / g.layout.stride;
    let nf = g.faces.len() as u32;
    let mut edges = reserve(g.faces.len() * 3)?;
    for &[a, b, c] in &g.faces {
        for (i, j) in [(a, b), (b, c), (c, a)] {
            edges.push([i.min(j), i.max(j)]);
        }
    }
    edges.sort_unstable();
    edges.dedup();
    let mut valence = filled(nv, 0u32)?;
    for edge in edges {
        for i in edge {
            valence[i as usize] += 1;
        }
    }
    if valence.contains(&0) {
        return Err(D3DXERR_INVALIDDATA);
    }
    let max = valence.into_iter().max().ok_or(D3DXERR_INVALIDDATA)?;
    let nv = nv as u32;
    Ok([1, 0, nf, nf, 0, nv, nv, max, nv, nv, 0, 0])
}

pub(super) unsafe fn save(
    p: &mut Playback,
    stream: Object,
    materials: Object,
    effects: Object,
    count: u32,
) -> Hr {
    if p.first != p.last {
        log::warn!("ID3DXPMesh::Save cannot encode nonempty vertex split records");
        return Err(E_NOTIMPL);
    }
    let (g, _) = p.levels.snapshot(p.at)?;
    let mut bytes =
        xsave::progressive_file(p.mesh.ptr(), materials, effects, count, &metadata(&g)?)?;
    let (written, _) = transfer(stream, 4, bytes.as_mut_ptr(), bytes.len())?;
    if written != bytes.len() {
        return Err(0x8003001du32 as HRESULT);
    } // STG_E_WRITEFAULT
    Ok(())
}

fn validate_outputs(materials: Out, effects: Out, count: *mut u32, out: Out) -> Hr {
    if out.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    let locations = [
        (materials as usize, 8),
        (effects as usize, 8),
        (count as usize, 4),
        (out as usize, 8),
    ];
    for (i, &(p, size)) in locations.iter().enumerate() {
        if p == 0 {
            continue;
        }
        checked_range(p as *const u8, size, true)?;
        if locations[..i]
            .iter()
            .any(|&(q, k)| q != 0 && q < p.saturating_add(size) && p < q.saturating_add(k))
        {
            return Err(D3DERR_INVALIDCALL);
        }
    }
    Ok(())
}

unsafe fn optional(p: Object) -> Hr<Option<Interface>> {
    if p.is_null() {
        Ok(None)
    } else {
        Interface::adopt(p).map(Some)
    }
}

pub unsafe extern "win64" fn D3DXCreatePMeshFromStream(
    stream: Object,
    flags: u32,
    device: Object,
    materials: Out,
    effects: Out,
    count: *mut u32,
    out: Out,
) -> HRESULT {
    run(|| {
        validate_outputs(materials, effects, count, out)?;
        if stream.is_null() || device.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let bytes = read_all(stream)?;
        let nodes = xfile::mesh_document(&bytes)?;
        let [node] = nodes.as_slice() else {
            return Err(D3DXERR_INVALIDDATA);
        };
        if node.kind != xfile::MESH {
            return Err(D3DXERR_INVALIDDATA);
        }
        let mut records = node.children.iter().filter(|child| child.kind == PM_INFO);
        let info = records.next().ok_or(D3DXERR_INVALIDDATA)?;
        if records.next().is_some() || info.data.len() < 48 || info.data.len() % 4 != 0 {
            return Err(D3DXERR_INVALIDDATA);
        }
        let mut words = [0; 12];
        for (word, bytes) in words.iter_mut().zip(info.data.chunks_exact(4)) {
            *word = u32::from_le_bytes(bytes.try_into().unwrap());
        }
        if words[0] != 1 || words[10] != 0 || words[11] != 0 {
            log::warn!("D3DXCreatePMeshFromStream cannot decode split records or multiple attribute ranges");
            return Err(D3DXERR_INVALIDDATA);
        }
        if info.data.len() != 48
            || words[2] != words[3]
            || words[5] != words[6]
            || words[8] != words[9]
        {
            return Err(D3DXERR_INVALIDDATA);
        }
        let mut mat = null_mut();
        let mut fx = null_mut();
        let mut n = 0;
        let mut raw = null_mut();
        succeed(xmesh::from_node(
            node,
            flags,
            device,
            null_mut(),
            if materials.is_null() {
                null_mut()
            } else {
                &mut mat
            },
            if effects.is_null() {
                null_mut()
            } else {
                &mut fx
            },
            &mut n,
            null_mut(),
            &mut raw,
        ))?;
        let mat = optional(mat)?;
        let fx = optional(fx)?;
        let input = Interface::adopt(raw)?;
        let g = Geometry::read(Mesh(input.ptr()))?;
        let expected = metadata(&g)?;
        if words != expected {
            return Err(D3DXERR_INVALIDDATA);
        }
        let nv = words[5] as usize;
        let neighbors = by_index(nv, &g.faces)?;
        let mut adjacency = reserve(g.faces.len())?;
        adjacency.extend(neighbors.chunks_exact(3).map(|a| [a[0], a[1], a[2]]));
        let mut order = reserve(nv)?;
        order.extend(0..nv as u32);
        let levels = Levels {
            full: g,
            order,
            steps: Vec::new(),
            adjacency,
        };
        let playback = Session::new(Playback {
            levels,
            first: 0,
            last: 0,
            at: 0,
            mesh: input,
            locked: [false; 2],
            writable: false,
        });
        let p = Progress {
            device: Interface::retain(device)?,
            playback,
        };
        validate_outputs(materials, effects, count, out)?;
        p.publish(out)?;
        for (ptr, item) in [(materials, mat), (effects, fx)] {
            if !ptr.is_null() {
                ptr.write_unaligned(item.map(Interface::into_raw).unwrap_or(null_mut()));
            }
        }
        if !count.is_null() {
            count.write_unaligned(n);
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::super::mesh_object::tests::TestDevice;
    use super::super::super::tests::grid;
    use super::*;

    #[repr(C)]
    struct Stream {
        table: *const usize,
        bytes: Vec<u8>,
        cursor: usize,
        short: bool,
    }
    unsafe extern "win64" fn read(
        this: *mut Stream,
        dest: *mut u8,
        capacity: u32,
        n: *mut u32,
    ) -> HRESULT {
        let stream = &mut *this;
        let remaining = &stream.bytes[stream.cursor..];
        let amount = remaining.len().min(capacity as usize).min(17);
        std::ptr::copy_nonoverlapping(remaining.as_ptr(), dest, amount);
        n.write_unaligned(amount as u32);
        stream.cursor += amount;
        if stream.cursor == stream.bytes.len() {
            1
        } else {
            S_OK
        }
    }
    unsafe extern "win64" fn append(
        this: *mut Stream,
        src: *const u8,
        bytes: u32,
        n: *mut u32,
    ) -> HRESULT {
        let stream = &mut *this;
        let written = bytes - u32::from(stream.short);
        stream
            .bytes
            .extend_from_slice(std::slice::from_raw_parts(src, written as usize));
        n.write_unaligned(written);
        S_OK
    }
    #[test]
    fn zero_split_stream_roundtrips_and_rejects_truncation_without_publication() {
        unsafe {
            let mut dev = TestDevice::new();
            let mut g = grid(2);
            g.attributes.fill(0);
            let src = g.create(dev.ptr(), 0x110).unwrap();
            let adjacency = by_index(4, &g.faces).unwrap();
            let mut raw = null_mut();
            assert_eq!(
                D3DXGeneratePMesh(
                    src.ptr(),
                    adjacency.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    4,
                    VERTEX,
                    &mut raw
                ),
                S_OK
            );
            let original = Interface::adopt(raw).unwrap();
            static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                [
                    0,
                    0,
                    0,
                    read as *const () as usize,
                    append as *const () as usize,
                ]
            });
            let mut stream = Stream {
                table,
                bytes: Vec::new(),
                cursor: 0,
                short: true,
            };
            let p: Object = addr_of_mut!(stream).cast();
            assert!(original.request(32, [p as u64, 0, 0, 0]).is_err());
            stream.short = false;
            stream.bytes.clear();
            original.request(32, [p as u64, 0, 0, 0]).unwrap();
            assert!(stream.bytes.starts_with(b"xof 0303bin 0032"));
            let mut count = 9u32;
            let mut output = 12usize as Object;
            let device = dev.ptr();
            let load = |n: &mut u32, dest: &mut Object| {
                D3DXCreatePMeshFromStream(p, 0x110, device, null_mut(), null_mut(), n, dest)
            };
            assert_eq!(load(&mut count, &mut output), S_OK);
            let result = Interface::adopt(output).unwrap();
            assert_eq!(count, 0);
            assert_eq!(Mesh(output).get(31).unwrap(), 4);
            assert_eq!(Mesh(output).get(28).unwrap(), 2);
            let decoded = Geometry::read_base(Mesh(output)).unwrap();
            assert_eq!(decoded.faces, g.faces);
            assert_eq!(decoded.vertices, g.vertices);
            stream.cursor = 0;
            stream.bytes.truncate(30);
            count = 19;
            output = 11usize as Object;
            assert!(load(&mut count, &mut output) < 0);
            assert_eq!((count, output as usize), (19, 11));
            drop((result, original, src));
            assert_eq!(dev.live.get(), 0);
        }
    }
}
