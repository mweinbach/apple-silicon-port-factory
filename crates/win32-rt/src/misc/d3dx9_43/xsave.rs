// SPDX-License-Identifier: LGPL-2.1-or-later
// Interface layouts from Wine 12.0-rc2 include/d3dx9anim.h (C) 2011 Dylan
// Smith and d3dx9mesh.h (C) 2009 David Adam and 2010 Tony Wasserka.
// See LICENSE-LGPL-2.1.
//! Serialize the mesh and frame hierarchy before replacing a VFS file.
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxsavemeshtox>
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxsavemeshhierarchytofile>

use super::{
    checked_method, checked_range,
    children::Object,
    file_save::Destination,
    frame::{Container, Frame},
    image::D3DXERR_INVALIDDATA as INVALID,
    math::D3DXMATRIX as Matrix,
    mesh_cpu::Mesh,
    mesh_object::Interface,
    mesh_parts::Geometry,
    surface_load::{run, Name},
    D3DERR_INVALIDCALL,
};
use crate::types::{E_OUTOFMEMORY, HRESULT};
use std::{
    collections::HashSet,
    mem::size_of,
    ptr::{addr_of_mut, null_mut},
};
mod animation;
mod mesh;
mod skin;
mod writer;
use writer::Writer;

const LIMIT: usize = 64 * 1024 * 1024;
type Hr<T = ()> = Result<T, HRESULT>;

fn check_array<T>(p: *const T, n: usize) -> Hr {
    if n > LIMIT / size_of::<T>() {
        return Err(E_OUTOFMEMORY);
    }
    checked_range(p, n, false)
}

unsafe fn name(p: *const u8) -> Hr<Vec<u8>> {
    if p.is_null() {
        return Ok(Vec::new());
    }
    Name::Ansi(p).check()?;
    Ok(crate::strings::cstr_slice(p).to_vec())
}

#[derive(Default)]
struct Hierarchy {
    visited: HashSet<usize>,
    targets: HashSet<Vec<u8>>,
}
impl Hierarchy {
    unsafe fn take<T: Copy>(&mut self, p: *const T) -> Hr<T> {
        if self.visited.len() >= 65536 || !self.visited.insert(p as usize) {
            return Err(INVALID);
        }
        checked_range(p, 1, false)?;
        Ok(p.read_unaligned())
    }

    unsafe fn frames(&mut self, w: &mut Writer, mut current: *const Frame, depth: usize) -> Hr {
        if depth > 55 {
            return Err(INVALID);
        }
        while !current.is_null() {
            let frame = self.take(current)?;
            let label = name(frame.name)?;
            if !label.is_empty() && !self.targets.insert(label.clone()) {
                return Err(INVALID);
            }
            w.block(b"Frame", &label)?;
            w.block(b"FrameTransformMatrix", b"")?;
            w.floats(frame.matrix.m.as_flattened(), b',', b";;")?;
            w.end()?;
            let mut ptr = frame.meshes;
            while !ptr.is_null() {
                let src = self.take(ptr)?;
                mesh::write(w, &src)?;
                ptr = src.next;
            }
            self.frames(w, frame.child, depth + 1)?;
            w.end()?;
            current = frame.sibling;
        }
        Ok(())
    }
}

unsafe fn hierarchy(
    file: Name,
    format: u32,
    root: *const Frame,
    controller: Object,
    saver: Object,
) -> HRESULT {
    run(|| {
        if root.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        if !saver.is_null() {
            log::warn!("D3DXSaveMeshHierarchyToFile: custom ID3DXSaveUserData callbacks require the XOF writer interface");
            return Err(D3DERR_INVALIDCALL);
        }
        let dest = Destination::new(file)?;
        let mut writer = Writer::new(format)?;
        let mut hierarchy = Hierarchy::default();
        hierarchy.frames(&mut writer, root, 0)?;
        animation::write(&mut writer, controller, &hierarchy.targets)?;
        dest.write(&writer.finish()?)
    })
}

pub(super) unsafe fn progressive_file(
    object: Object,
    materials: Object,
    effects: Object,
    num_materials: u32,
    metadata: &[u32],
) -> Hr<Vec<u8>> {
    let mut writer = Writer::new(0)?;
    let input = Container {
        kind: 1,
        mesh: object,
        materials,
        effects,
        num_materials,
        ..Default::default()
    };
    mesh::write_with_lod(&mut writer, &input, Some(metadata))?;
    writer.finish()
}

unsafe fn mesh_file(
    file: Name,
    object: Object,
    adjacency: *const u32,
    materials: *const std::ffi::c_void,
    effects: *const std::ffi::c_void,
    num_materials: u32,
    format: u32,
) -> HRESULT {
    run(|| {
        let dest = Destination::new(file)?;
        let mut writer = Writer::new(format)?;
        let input = Container {
            kind: 1,
            mesh: object,
            adjacency,
            materials,
            effects,
            num_materials,
            ..Default::default()
        };
        mesh::write(&mut writer, &input)?;
        dest.write(&writer.finish()?)
    })
}

macro_rules! exports {
    ($mesh:ident,$tree:ident,$name:ident,$ty:ty) => {
        pub unsafe extern "win64" fn $mesh(
            file: *const $ty,
            object: Object,
            adjacency: *const u32,
            materials: *const std::ffi::c_void,
            effects: *const std::ffi::c_void,
            count: u32,
            format: u32,
        ) -> HRESULT {
            mesh_file(
                Name::$name(file),
                object,
                adjacency,
                materials,
                effects,
                count,
                format,
            )
        }
        pub unsafe extern "win64" fn $tree(
            file: *const $ty,
            format: u32,
            root: *const std::ffi::c_void,
            controller: Object,
            saver: Object,
        ) -> HRESULT {
            hierarchy(Name::$name(file), format, root.cast(), controller, saver)
        }
    };
}
exports!(D3DXSaveMeshToXA, D3DXSaveMeshHierarchyToFileA, Ansi, u8);
exports!(D3DXSaveMeshToXW, D3DXSaveMeshHierarchyToFileW, Wide, u16);

#[cfg(test)]
mod tests {
    use super::super::{
        animation_controller::D3DXCreateAnimationController,
        keyframes::{ImportedChannel, Key, NativeSet},
        mesh_object::tests::TestDevice,
        primitives::create_box,
        xfile,
        xmesh::D3DXLoadMeshFromXInMemory,
        D3DXVECTOR3,
    };
    use super::*;
    use crate::types::S_OK;

    #[test]
    fn text_binary_and_mszip_roundtrip_mesh_vertices_normals_and_materials() {
        unsafe {
            let mut device = TestDevice::new();
            let mut raw = null_mut();
            assert_eq!(
                create_box(device.ptr(), 1., 2., 3., &mut raw, null_mut()),
                S_OK
            );
            let obj = Interface::adopt(raw).unwrap();
            let original = Geometry::read(Mesh(obj.ptr())).unwrap();
            let mut material = [0u8; 80];
            material[0..4].copy_from_slice(&1f32.to_le_bytes());
            material[72..].copy_from_slice(&(c"atlas.dds".as_ptr() as usize).to_le_bytes());
            let input = Container {
                kind: 1,
                mesh: obj.ptr(),
                num_materials: 1,
                materials: material.as_ptr().cast(),
                ..Default::default()
            };
            for format in 0..4 {
                let mut writer = Writer::new(format).unwrap();
                mesh::write(&mut writer, &input).unwrap();
                let bytes = writer.finish().unwrap();
                let nodes = xfile::mesh_document(&bytes).unwrap();
                assert_eq!(nodes.len(), 1);
                assert!(nodes[0].kind == xfile::MESH);
                let mut result = null_mut();
                let mut count = 0;
                let mut materials = null_mut();
                assert_eq!(
                    D3DXLoadMeshFromXInMemory(
                        bytes.as_ptr().cast(),
                        bytes.len() as u32,
                        0x220,
                        device.ptr(),
                        null_mut(),
                        &mut materials,
                        null_mut(),
                        &mut count,
                        &mut result
                    ),
                    S_OK,
                    "format {format}"
                );
                let mesh = Interface::adopt(result).unwrap();
                let _materials = Interface::adopt(materials).unwrap();
                assert_eq!(count, 1);
                let copy = Geometry::read(Mesh(mesh.ptr())).unwrap();
                assert_eq!(copy.faces.len(), original.faces.len());
                assert_eq!(copy.layout.fvf, original.layout.fvf);
                for (a, b) in original
                    .faces
                    .iter()
                    .flatten()
                    .zip(copy.faces.iter().flatten())
                {
                    let stride = original.layout.stride;
                    assert_eq!(
                        &original.vertices[*a as usize * stride..(*a as usize + 1) * stride],
                        &copy.vertices[*b as usize * stride..(*b as usize + 1) * stride]
                    );
                }
            }
        }
    }
    #[test]
    fn hierarchy_preserves_transforms_and_animation_references_and_rejects_cycles() {
        unsafe {
            let mut frame = Frame {
                name: c"Root".as_ptr().cast(),
                matrix: Matrix::identity(),
                ..Default::default()
            };
            frame.matrix.m[3][0] = 3.5;
            let mut controller = null_mut();
            assert_eq!(
                D3DXCreateAnimationController(1, 1, 1, 1, &mut controller),
                S_OK
            );
            let controller = Interface::adopt(controller).unwrap();
            let channel = ImportedChannel {
                name: b"Root\0".to_vec(),
                translation: vec![Key {
                    time: 12.,
                    value: D3DXVECTOR3 {
                        x: 1.,
                        y: 0.,
                        z: 0.,
                    },
                }],
                ..Default::default()
            };
            let set = NativeSet::imported(b"Move\0".to_vec(), 24, true, vec![channel]).unwrap();
            controller.request(8, [set.ptr() as u64]).unwrap();
            for format in 0..4 {
                let mut w = Writer::new(format).unwrap();
                let mut tree = Hierarchy::default();
                tree.frames(&mut w, &frame, 0).unwrap();
                animation::write(&mut w, controller.ptr(), &tree.targets).unwrap();
                let bytes = w.finish().unwrap();
                let nodes = xfile::mesh_document(&bytes).unwrap();
                assert_eq!(nodes.len(), 3);
                assert_eq!(&nodes[0].children[0].data[48..52], &3.5f32.to_le_bytes());
                assert!(nodes[2].kind == xfile::ANIMATION_SET);
                assert!(nodes[2].children[0].children[0].is_reference);
            }
            frame.child = &mut frame;
            let mut w = Writer::new(0).unwrap();
            assert_eq!(Hierarchy::default().frames(&mut w, &frame, 0), Err(INVALID));
            assert!(Writer::new(4).is_err());
        }
    }
}
