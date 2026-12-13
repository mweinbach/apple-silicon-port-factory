// SPDX-License-Identifier: LGPL-2.1-or-later
//! X-file control nets. See the Direct3D 9 PatchMesh9, Patch and
//! D3DXLoadPatchMeshFromXof documentation. The SDK signature and x86 @28
//! import, as well as all Wine d3dx9_24–43 specs, have seven arguments.
//! Wine's header adds an erroneous adjacency result before the materials.

use super::super::patch_object;
use super::{
    blob, bytes, check, checked_size, data::Snapshot, material, storage, xfile, Guid, Hr, Layout,
    Node, Object, Outputs, Piece, Reader, D3DXERR_INVALIDDATA as INVALID, E_FAIL, S_OK,
};
use crate::com::guid;
use crate::types::HRESULT;
use std::ptr::null_mut;

const PATCH: Guid = guid("d02c95cc-edba-4305-9b5d-1820d7704bbf");
const PATCH9: Guid = guid("b9ec94e1-b9a6-4251-ba18-94893f02c0ea");

pub(super) fn is_patch(kind: Guid) -> bool {
    kind == PATCH || kind == PATCH9
}

pub(super) fn unsupported(kind: Guid) -> bool {
    [
        xfile::SKIN_WEIGHTS,
        xfile::XSKIN_MESH_HEADER,
        guid("b6e70a0e-8ef9-4e83-94ad-ecc8b0c04897"), // FVFData
        guid("bf22e553-292c-4781-9fea-62bd554bdd93"), // DeclData
    ]
    .contains(&kind)
}

// The X Patch template numbers the outer perimeter first and continues
// with an inner spiral (also illustrated in X Files, section 21.5.29,
// figure 21.4). Preserve control zero and the first edge as the +u axis.
// The CPU evaluator consumes triangular rows of 1,2,3,4 points and
// rectangular rows of four points.
const CUBIC_TRI: &[usize] = &[0, 1, 8, 2, 9, 7, 3, 4, 5, 6];
const CUBIC_RECT: &[usize] = &[0, 1, 2, 3, 11, 12, 13, 4, 10, 15, 14, 5, 9, 8, 7, 6];

struct Net {
    info: [u32; 3],
    layout: Layout,
    vertices: Vec<u8>,
    indices: Vec<u8>,
    attributes: Vec<u32>,
    materials: Vec<material::Material>,
}

impl Net {
    unsafe fn parse(node: &Node) -> Hr<Self> {
        let mut reader = Reader::new(&node.data);
        let explicit = if node.kind == PATCH9 {
            Some([reader.u32()?, reader.u32()?, reader.u32()?])
        } else if node.kind == PATCH {
            None
        } else {
            return Err(INVALID);
        };
        // Both templates end in the same indexed Vector array and child
        // records as a Mesh. Keep its contours intact instead of triangulating.
        let mut piece = Piece::parse_geometry(reader.0, &node.children)?;
        if piece.vertices.is_empty() || piece.vertices.len() > 65536 {
            return Err(INVALID);
        }
        let controls = *piece.polygons.counts.first().ok_or(INVALID)?;
        if piece.polygons.counts.iter().any(|&n| n != controls) {
            return Err(INVALID);
        }
        let info = match (explicit, controls) {
            (Some(info), _) => info,
            (None, 10) => [2, 3, 0],
            (None, 16) => [1, 3, 0],
            (None, 15) => {
                // Legacy quartic triangles have no D3DDEGREETYPE.
                log::warn!("D3DXLoadPatchMeshFromXof: legacy quartic triangle");
                return Err(INVALID);
            }
            _ => return Err(INVALID),
        };
        let order: &[usize] = match info {
            [1, 3, 0..=2] => CUBIC_RECT,
            [2, 3, 0] => CUBIC_TRI,
            [3, 3, 0] if piece.fvf & super::NORMAL != 0 => &[0, 1, 2],
            [1 | 2, 2 | 5, _] => {
                log::warn!("D3DXLoadPatchMeshFromXof: unverified non-cubic X control ordering");
                return Err(INVALID);
            }
            _ => return Err(INVALID),
        };
        if controls as usize != order.len() {
            return Err(INVALID);
        }
        let mut indices = storage(checked_size(piece.polygons.indices.len(), 2)?)?;
        for patch in piece.polygons.indices.chunks_exact(order.len()) {
            for &i in order {
                let index = u16::try_from(patch[i]).map_err(|_| INVALID)?;
                indices.extend_from_slice(&index.to_le_bytes());
            }
        }
        let layout = Layout::from_fvf(piece.fvf)?;
        let mut vertices = bytes(checked_size(piece.vertices.len(), layout.stride)?)?;
        for (vertex, dst) in piece
            .vertices
            .iter()
            .zip(vertices.chunks_exact_mut(layout.stride))
        {
            vertex.write(dst, piece.fvf);
        }
        if piece.attributes.is_empty() {
            piece.attributes = storage(piece.polygons.counts.len())?;
            piece.attributes.resize(piece.polygons.counts.len(), 0);
        }
        Ok(Self {
            info,
            layout,
            vertices,
            indices,
            attributes: piece.attributes,
            materials: piece.materials,
        })
    }

    unsafe fn publish(self, options: u32, device: Object, out: Outputs) -> Hr<()> {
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
        let patch = patch_object::imported(
            self.info,
            &self.layout,
            &self.vertices,
            &self.indices,
            self.attributes,
            options,
            device,
        )?;
        // Device and buffer methods may have invalidated any guest output.
        out.validate()?;
        for (destination, contents) in [(out.materials, materials), (out.effects, effects)] {
            if !destination.is_null() {
                destination.write_unaligned(contents.map(blob::new).unwrap_or(null_mut()));
            }
        }
        if !out.count.is_null() {
            out.count.write_unaligned(self.materials.len() as u32);
        }
        out.mesh.write_unaligned(patch.into_raw());
        Ok(())
    }
}

unsafe fn load(source: Object, options: u32, device: Object, out: Outputs) -> Hr<()> {
    out.validate()?;
    check(device.cast::<usize>(), 1, false)?;
    check(source.cast::<usize>(), 1, false)?;
    let net = {
        let mut snapshot = Snapshot::new();
        let document = snapshot.patch(source)?;
        Net::parse(&document).map_err(|error| if error == E_FAIL { INVALID } else { error })?
    };
    net.publish(options, device, out)
}

pub unsafe extern "win64" fn D3DXLoadPatchMeshFromXof(
    source: Object,
    options: u32,
    device: Object,
    materials: *mut Object,
    effects: *mut Object,
    count: *mut u32,
    mesh: *mut Object,
) -> HRESULT {
    let out = Outputs {
        adjacency: null_mut(),
        materials,
        effects,
        count,
        skin: null_mut(),
        mesh,
    };
    load(source, options, device, out).err().unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::super::{
        checked_method,
        mesh_cpu::Mesh,
        mesh_object::{tests::TestDevice, Interface},
        mesh_parts::Geometry,
        D3DERR_INVALIDCALL,
    };
    use super::*;
    use crate::com::com_call_slot_raw;

    const RECT: &str = "xof 0303txt 0032 PatchMesh9 Sheet {1;3;0;
        16;0;0;0;,1;0;0;,2;0;0;,3;0;0;,
        0;1;0;,1;1;0;,2;1;0;,3;1;0;,
        0;2;0;,1;2;0;,2;2;0;,3;2;0;,
        0;3;0;,1;3;0;,2;3;0;,3;3;0;;
        1;16;0,1,2,3,7,11,15,14,13,12,8,4,5,6,10,9;;
        MeshMaterialList {2;1;1;;
          Material {1;0;0;1;;1;0;0;0;;0;0;0;;}
          Material {0;1;0;1;;4;1;1;1;;0;0;0;;TextureFilename {\"leaf.png\";}} }
        }";
    const TRI: &str = "xof 0303txt 0032 PatchMesh Bowl {
        10;0;0;0;,1;0;0;,0;1;0;,2;0;0;,1;1;1;,0;2;0;,
        3;0;0;,2;1;0;,1;2;0;,0;3;0;;1;10;0,1,3,6,7,8,9,5,2,4;;}";
    const NP: &str = "xof 0303txt 0032 PatchMesh9 Smooth {3;3;0;
        3;0;0;0;,1;0;0;,0;1;0;;1;3;0,1,2;;
        MeshNormals {1;0;0;2;;1;3;0,0,0;;}
        MeshTextureCoords {3;0;0;,1;0;,0;1;;}
        MeshVertexColors {1;2;0;1;0;1;;;}
        }";

    unsafe fn source(text: &str) -> Interface {
        let nodes = xfile::mesh_document(text.as_bytes()).unwrap();
        Interface::adopt(xfile::data_for_node(&nodes[0]).unwrap()).unwrap()
    }

    unsafe fn payload(buffer: &Interface) -> &[u8] {
        let addr = com_call_slot_raw(buffer.ptr(), 3, &[]).unwrap() as *const u8;
        let len = com_call_slot_raw(buffer.ptr(), 4, &[]).unwrap() as usize;
        std::slice::from_raw_parts(addr, len)
    }

    unsafe fn controls<const N: usize>(net: Mesh) {
        assert_eq!(net.get(6).unwrap(), N as u32);
        let indices = net
            .with_buffer(14, 0x10, |p| Ok(p.cast::<[u16; N]>().read_unaligned()))
            .unwrap();
        assert_eq!(indices, std::array::from_fn(|i| i as u16));
    }

    #[test]
    fn typed_loader_has_the_seven_slot_sdk_abi() {
        let entry: unsafe extern "win64" fn(
            Object,
            u32,
            Object,
            *mut Object,
            *mut Object,
            *mut u32,
            *mut Object,
        ) -> HRESULT = D3DXLoadPatchMeshFromXof;
        for version in 24..=43 {
            assert_eq!(
                crate::lookup(&format!("d3dx9_{version}.dll"), "D3DXLoadPatchMeshFromXof"),
                Some(entry as *const ())
            );
        }
    }

    #[test]
    fn cubic_sheet_reorders_controls_owns_texture_strings_and_tessellates() {
        unsafe {
            let mut device = TestDevice::new();
            let data = source(RECT);
            let [mut mat, mut fx, mut patch] = [null_mut(); 3];
            let mut count = 99;
            assert_eq!(
                D3DXLoadPatchMeshFromXof(
                    data.ptr(),
                    0x220,
                    device.ptr(),
                    &mut mat,
                    &mut fx,
                    &mut count,
                    &mut patch
                ),
                S_OK
            );
            drop(data);
            assert_eq!(count, 2);
            let owner = Interface::adopt(patch).unwrap();
            let mesh = Mesh(owner.ptr());
            assert_eq!(mesh.get(3).unwrap(), 1);
            assert_eq!(mesh.get(4).unwrap(), 16);
            assert_eq!(mesh.get(7).unwrap(), 1);
            assert_eq!(device.index.get(), [32, 0, 101, 1]);
            controls::<16>(mesh);
            let mut info = [0u32; 3];
            owner.request(9, [info.as_mut_ptr() as u64]).unwrap();
            assert_eq!(info, [1, 3, 0]);
            let material = Interface::adopt(mat).unwrap();
            let effects = Interface::adopt(fx).unwrap();
            let buffer = payload(&material);
            assert_eq!(f32::from_le_bytes(buffer[144..148].try_into().unwrap()), 4.);
            let address = u64::from_le_bytes(buffer[152..160].try_into().unwrap()) as usize;
            let index = address.checked_sub(buffer.as_ptr() as usize).unwrap();
            assert_eq!(&buffer[index..index + 9], b"leaf.png\0");
            assert!(payload(&effects).windows(9).any(|s| s == b"leaf.png\0"));
            let dest = Geometry {
                layout: Layout::from_fvf(2).unwrap(),
                vertices: vec![0; 9 * 12],
                faces: vec![[0, 1, 2]; 8],
                attributes: vec![0; 8],
                options: 0x220,
            }
            .create(device.ptr(), 0x220)
            .unwrap();
            let (hr, _) = crate::call_guest8_xmm(
                checked_method(patch, 24).unwrap(),
                patch as u64,
                0,
                dest.ptr() as u64,
                0,
                0,
                0,
                0,
                0,
                [0, 1f32.to_bits() as u128, 0, 0],
            );
            assert_eq!(hr as HRESULT, S_OK);
            let output = Geometry::read(Mesh(dest.ptr())).unwrap();
            assert_eq!(output.attributes, [1; 8]);
            for (i, v) in output.vertices.chunks_exact(12).enumerate() {
                let value = |offset| f32::from_le_bytes(v[offset..offset + 4].try_into().unwrap());
                assert_eq!(
                    [value(0), value(4), value(8)],
                    [(i % 3) as f32 * 1.5, (i / 3) as f32 * 1.5, 0.]
                );
            }
            drop((material, effects, owner, dest));
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    #[test]
    fn legacy_triangle_and_npatch_load_distinct_vertex_layouts() {
        unsafe {
            let mut device = TestDevice::new();
            for (text, info) in [(TRI, [2, 3, 0]), (NP, [3, 3, 0])] {
                let data = source(text);
                let [mut mat, mut fx, mut patch] = [1usize as Object; 3];
                let mut count = 33;
                assert_eq!(
                    D3DXLoadPatchMeshFromXof(
                        data.ptr(),
                        0x110,
                        device.ptr(),
                        &mut mat,
                        &mut fx,
                        &mut count,
                        &mut patch
                    ),
                    S_OK
                );
                assert!(mat.is_null() && fx.is_null() && count == 0);
                let owner = Interface::adopt(patch).unwrap();
                let mut actual = [0u32; 3];
                owner.request(9, [actual.as_mut_ptr() as u64]).unwrap();
                assert_eq!(actual, info);
                let mesh = Mesh(patch);
                if info[0] == 2 {
                    controls::<10>(mesh);
                } else {
                    controls::<3>(mesh);
                    let decl = mesh.declaration(true).unwrap();
                    assert_eq!(Layout::read(decl.as_ptr()).unwrap().fvf, 0x152);
                    let vertex = mesh
                        .with_buffer(12, 0x10, |p| {
                            Ok(p.add(72).cast::<[u32; 9]>().read_unaligned())
                        })
                        .unwrap();
                    assert_eq!(vertex[5], 1f32.to_bits());
                    assert_eq!(vertex[6], 0xff00ff00);
                    assert_eq!(vertex[8], 1f32.to_bits());
                }
                drop(owner);
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
        }
    }

    #[test]
    fn malformed_nets_and_device_failures_leave_unaligned_outputs_untouched() {
        unsafe {
            let mut device = TestDevice::new();
            let mut slots = [0xa5u8; 30];
            let mut call = |data: Object, options| {
                let p = slots.as_mut_ptr();
                D3DXLoadPatchMeshFromXof(
                    data,
                    options,
                    device.ptr(),
                    p.add(1).cast(),
                    p.add(9).cast(),
                    p.add(17).cast(),
                    p.add(21).cast(),
                )
            };
            assert_eq!(call(null_mut(), 0), D3DERR_INVALIDCALL);
            for text in [
                RECT.replace("1;3;0;\n", "2;3;0;\n"),
                RECT.replace("13,12", "99,12"),
                RECT.replace("1;3;0;\n", "1;4;0;\n"),
                TRI.replace("PatchMesh Bowl", "Mesh Bowl"),
                NP.replace("MeshNormals {1;0;0;2;;1;3;0,0,0;;}", ""),
                NP.replace("MeshTextureCoords", "FVFData {2;1;0;;} MeshTextureCoords"),
                RECT.replace(
                    "TextureFilename",
                    "EffectInstance {\"leaf.fx\"; EffectDWord {2;}} TextureFilename",
                ),
            ] {
                let data = source(&text);
                assert_eq!(call(data.ptr(), 0), INVALID, "{text}");
            }
            let data = source(RECT);
            assert_eq!(call(data.ptr(), 1), D3DERR_INVALIDCALL);
            drop(call);
            for fail in [26, 27, 11, 12, 111] {
                device.fail.set(fail);
                let p = slots.as_mut_ptr();
                assert!(
                    D3DXLoadPatchMeshFromXof(
                        data.ptr(),
                        0x110,
                        device.ptr(),
                        p.add(1).cast(),
                        p.add(9).cast(),
                        p.add(17).cast(),
                        p.add(21).cast()
                    ) < 0
                );
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
            let output = slots.as_mut_ptr().cast::<Object>();
            assert_eq!(
                D3DXLoadPatchMeshFromXof(
                    data.ptr(),
                    0x110,
                    device.ptr(),
                    output,
                    null_mut(),
                    null_mut(),
                    output
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(slots, [0xa5; 30]);
        }
    }
}
