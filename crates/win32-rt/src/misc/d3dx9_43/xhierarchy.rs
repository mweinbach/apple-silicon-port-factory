// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/mesh.c, include/d3dx9anim.h.
// Copyright (C) 2005 Henri Verbeet, 2006 Ivan Gyurdiev, 2009 David Adam,
// 2010 Tony Wasserka, 2011 Dylan Smith, 2011 Michael Mc Donnell,
// 2013 Christian Costa.
//! D3DX9 X-file hierarchies. The application provides all frame and
//! container storage. Mesh interfaces and buffers belong to the loader
//! only through the corresponding allocation and user-data callbacks.

use super::frame::{Container, D3DXFrameDestroy, Frame};
use super::image::D3DXERR_INVALIDDATA;
use super::mesh_object::Interface;
use super::surface_load::Name;
use super::xfile::{self, Node};
use super::{checked_method, checked_range, xanimation, xmesh, D3DERR_INVALIDCALL, D3DXMATRIX};
use crate::misc::dbghelp::paths_local::{absolute_local, local_file, Unit};
use crate::types::{E_FAIL, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, S_OK};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::Arc;

type Object = *mut c_void;
type Hr<T = ()> = Result<T, HRESULT>;
const MAX_BYTES: usize = 64 << 20;
const MAX_NODES: usize = 65_536;

#[repr(C)]
struct MeshData {
    kind: u32,
    padding: u32,
    mesh: Object,
}
const _: () = assert!(size_of::<MeshData>() == 16);

fn status(hr: HRESULT) -> Hr {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

fn name_z(name: &[u8]) -> Hr<Vec<u8>> {
    if name.contains(&0) {
        return Err(D3DXERR_INVALIDDATA);
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(name.len() + 1).map_err(|_| E_OUTOFMEMORY)?;
    bytes.extend_from_slice(name);
    bytes.push(0);
    Ok(bytes)
}

unsafe fn buffer_pointer(buffer: Option<&Interface>) -> Hr<u64> {
    let Some(buffer) = buffer else { return Ok(0) };
    let object = buffer.ptr();
    let method = checked_method(object, 3)?; // ID3DXBuffer::GetBufferPointer
    Ok(crate::call_guest8(method, object as u64, 0, 0, 0, 0, 0, 0, 0))
}

enum Source {
    Memory(*const u8, usize),
    File(Name),
}

impl Source {
    unsafe fn bytes(self) -> Hr<Vec<u8>> {
        match self {
            Self::Memory(ptr, len) => {
                if len == 0 || ptr.is_null() {
                    return Err(D3DERR_INVALIDCALL);
                }
                if len > MAX_BYTES {
                    return Err(D3DXERR_INVALIDDATA);
                }
                checked_range(ptr, len, false)?;
                let mut data = Vec::new();
                data.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
                data.resize(len, 0);
                if !crate::crash::safe_read(ptr as u64, &mut data) {
                    return Err(D3DERR_INVALIDCALL);
                }
                Ok(data)
            }
            Self::File(name) => {
                // Reject devices, UNC names, and links out of the guest
                // mount. Open the validated spelling through Win32 and
                // limit the size on the resulting file handle.
                let path = match name {
                    Name::Ansi(p) if !p.is_null() => u8::read(p, 32_768),
                    Name::Wide(p) if !p.is_null() => u16::read(p, 32_768),
                    _ => return Err(D3DERR_INVALIDCALL),
                }
                .map_err(|_| D3DXERR_INVALIDDATA)?;
                let path = absolute_local(&path).map_err(|_| D3DXERR_INVALIDDATA)?;
                local_file(&path).map_err(|_| D3DXERR_INVALIDDATA)?;
                match name {
                    Name::Ansi(_) => Name::Ansi(u8::encode(&path).as_ptr()).file_limited(MAX_BYTES),
                    Name::Wide(_) => Name::Wide(u16::encode(&path).as_ptr()).file_limited(MAX_BYTES),
                }
            }
        }
    }
}

#[derive(Default)]
struct Links {
    frame: *mut Frame,
    last_child: *mut Frame,
    last_mesh: *mut Container,
}

struct Builder {
    device: Object,
    options: u32,
    allocator: Object,
    user: Object,
    root: *mut Frame,
    // Element 0 is the list of top-level siblings, without a parent.
    links: Vec<Links>,
    // Validate distinct allocator-owned storage including odd addresses.
    storage: BTreeMap<usize, usize>,
}

impl Drop for Builder {
    fn drop(&mut self) {
        if !self.root.is_null() {
            // Only nodes successfully created and linked are owned here.
            // No caller output points to a partial hierarchy.
            let hr = unsafe { D3DXFrameDestroy(self.root.cast(), self.allocator) };
            if hr < 0 {
                log::warn!("D3DXLoadMeshHierarchyFromX rollback failed with {hr:#x}");
            }
        }
    }
}

impl Builder {
    fn claim<T>(&mut self, ptr: *mut T) -> Hr {
        checked_range(ptr, 1, true)?;
        let start = ptr as usize;
        let end = start.checked_add(size_of::<T>()).ok_or(D3DERR_INVALIDCALL)?;
        let conflicts = [self.device, self.allocator, self.user].into_iter().any(|p| {
            !p.is_null() && (p as usize) < end && (p as usize).saturating_add(size_of::<Object>()) > start
        });
        if conflicts || self.storage.range(..end).next_back().is_some_and(|(_, stop)| *stop > start) {
            return Err(D3DERR_INVALIDCALL);
        }
        self.storage.insert(start, end);
        Ok(())
    }

    unsafe fn frame(&mut self, name: Option<&[u8]>) -> Hr<*mut Frame> {
        let text = name.map(name_z).transpose()?;
        let name = text.as_ref().map_or(null(), |bytes| bytes.as_ptr());
        // ID3DXAllocateHierarchy has no IUnknown prefix. Require the
        // matching destructor before transferring any ownership.
        checked_method(self.allocator, 2)?;
        let create = checked_method(self.allocator, 0)?;
        let mut frame: *mut Frame = null_mut();
        let hr = crate::call_guest8(
            create,
            self.allocator as u64,
            name as u64,
            addr_of_mut!(frame) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 || frame.is_null() {
            return Err(E_FAIL);
        }
        self.claim(frame)?;
        addr_of_mut!((*frame).matrix).write_unaligned(D3DXMATRIX::identity());
        addr_of_mut!((*frame).meshes).write_unaligned(null_mut());
        addr_of_mut!((*frame).sibling).write_unaligned(null_mut());
        addr_of_mut!((*frame).child).write_unaligned(null_mut());
        Ok(frame)
    }

    unsafe fn append_frame(&mut self, parent: usize, name: Option<&[u8]>) -> Hr<usize> {
        self.links.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let frame = self.frame(name)?;
        let owner = &mut self.links[parent];
        if parent == 0 && owner.last_child.is_null() {
            self.root = frame;
        } else {
            let link = if owner.last_child.is_null() {
                addr_of_mut!((*owner.frame).child)
            } else {
                addr_of_mut!((*owner.last_child).sibling)
            };
            if let Err(hr) = checked_range(link, 1, true) {
                D3DXFrameDestroy(frame.cast(), self.allocator);
                return Err(hr);
            }
            link.write_unaligned(frame);
        }
        owner.last_child = frame;
        let index = self.links.len();
        self.links.push(Links { frame, ..Default::default() });
        Ok(index)
    }

    unsafe fn user_data(&self, slot: usize, owner: Object, node: &Arc<Node>) -> Hr {
        if self.user.is_null() {
            return Ok(());
        }
        let method = checked_method(self.user, slot)?;
        let data = Interface::adopt(xfile::data_for_node(node)?)?;
        let file = data.ptr() as u64;
        let (a, b) = if slot == 0 { (file, 0) } else { (owner as u64, file) };
        status(crate::call_guest8(method, self.user as u64, a, b, 0, 0, 0, 0, 0) as HRESULT)
    }

    unsafe fn mesh(&mut self, owner: usize, node: &Arc<Node>) -> Hr {
        let mut adjacency = null_mut();
        let mut materials = null_mut();
        let mut effects = null_mut();
        let mut count = 0;
        let mut skin = null_mut();
        let mut mesh = null_mut();
        let hr = xmesh::from_node(
            node,
            self.options,
            self.device,
            &mut adjacency,
            &mut materials,
            &mut effects,
            &mut count,
            &mut skin,
            &mut mesh,
        );
        status(hr)?;
        // Adopt every returned reference before processing any output.
        // The client must retain the objects and copy arrays it needs.
        let owned = [adjacency, materials, effects, skin, mesh].map(|p| {
            if p.is_null() {
                Ok(None)
            } else {
                Interface::adopt(p).map(Some)
            }
        });
        let [adjacency, materials, effects, skin, mesh] = owned;
        let (adjacency, materials, effects, skin) = (adjacency?, materials?, effects?, skin?);
        let Some(mesh) = mesh? else {
            // A validated Mesh with zero vertices and zero faces has no
            // allocation callback and contributes no container.
            return if node.data.as_slice() == [0u8; 8]
                && count == 0
                && adjacency.is_none()
                && materials.is_none()
                && effects.is_none()
                && skin.is_none()
            {
                Ok(())
            } else {
                Err(E_FAIL)
            };
        };
        let mesh_data = MeshData { kind: 1, padding: 0, mesh: mesh.ptr() };
        let name = name_z(&node.name)?;
        let mut container: *mut Container = null_mut();
        let args = [
            self.allocator as u64,
            name.as_ptr() as u64,
            std::ptr::from_ref(&mesh_data) as u64,
            buffer_pointer(materials.as_ref())?,
            buffer_pointer(effects.as_ref())?,
            count as u64,
            buffer_pointer(adjacency.as_ref())?,
            skin.as_ref().map_or(0, |s| s.ptr() as u64),
            addr_of_mut!(container) as u64,
        ];
        let destroy = checked_method(self.allocator, 3)?;
        let create = checked_method(self.allocator, 1)?;
        let Some(hr) = crate::call_guest9(create, args) else {
            log::warn!("D3DXLoadMeshHierarchyFromX requires the nine-slot CreateMeshContainer dispatcher");
            return Err(E_NOTIMPL);
        };
        status(hr as HRESULT)?;
        if container.is_null() {
            return Err(E_FAIL);
        }
        self.claim(container)?;
        addr_of_mut!((*container).next).write_unaligned(null_mut());
        let list = &mut self.links[owner];
        let link = if list.last_mesh.is_null() {
            addr_of_mut!((*list.frame).meshes)
        } else {
            addr_of_mut!((*list.last_mesh).next)
        };
        if let Err(hr) = checked_range(link, 1, true) {
            crate::call_guest8(destroy, self.allocator as u64, container as u64, 0, 0, 0, 0, 0, 0);
            return Err(hr);
        }
        link.write_unaligned(container);
        list.last_mesh = container;
        if !self.user.is_null() {
            for child in &node.children {
                if !xmesh::mesh_child(&child.kind) {
                    self.user_data(2, container.cast(), child)?;
                }
            }
        }
        Ok(())
    }

    unsafe fn build(&mut self, roots: &[Arc<Node>], wants_animation: bool) -> Hr {
        // Resolve traversal and parent indices before any external callback.
        // The parser can share a referenced object between several nodes.
        // Bound the expanded hierarchy as well as the original file size.
        if roots.len() > MAX_NODES {
            return Err(E_OUTOFMEMORY);
        }
        let mut pending = Vec::new();
        pending.try_reserve_exact(roots.len()).map_err(|_| E_OUTOFMEMORY)?;
        pending.extend(roots.iter().rev().map(|n| (0usize, n)));
        let mut plan = Vec::new();
        let mut frame_count = 0usize;
        let mut budget = MAX_BYTES;
        let mut remaining = MAX_NODES;
        while let Some((parent, node)) = pending.pop() {
            remaining = remaining.checked_sub(1).ok_or(E_OUTOFMEMORY)?;
            budget = budget.checked_sub(node.name.len() + node.data.len()).ok_or(E_OUTOFMEMORY)?;
            // The controller imports top-level sets, animations and tick
            // rates once all target frame addresses are stable. Without
            // that output, these remain visible to LoadTopLevelData.
            if wants_animation && xanimation::animation_child(&node.kind) {
                if parent != 0 {
                    return Err(D3DXERR_INVALIDDATA);
                }
                continue;
            }
            if node.kind == xfile::FRAME || (parent == 0 && node.kind == xfile::MESH) {
                frame_count += 1;
            }
            if node.kind == xfile::FRAME {
                if node.children.len() + pending.len() > remaining {
                    return Err(E_OUTOFMEMORY);
                }
                pending.try_reserve(node.children.len()).map_err(|_| E_OUTOFMEMORY)?;
                pending.extend(node.children.iter().rev().map(|n| (frame_count, n)));
            } else if node.kind == xfile::MESH {
                remaining = remaining.checked_sub(node.children.len()).ok_or(E_OUTOFMEMORY)?;
                for child in &node.children {
                    if wants_animation && xanimation::animation_child(&child.kind) {
                        return Err(D3DXERR_INVALIDDATA);
                    }
                    budget = budget.checked_sub(child.name.len() + child.data.len()).ok_or(E_OUTOFMEMORY)?;
                }
            } else if parent != 0 && node.kind == xfile::FRAME_TRANSFORM_MATRIX && node.data.len() != 64 {
                return Err(E_FAIL);
            }
            plan.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            plan.push((parent, node));
        }
        self.links.try_reserve_exact(frame_count + 1).map_err(|_| E_OUTOFMEMORY)?;
        self.links.push(Links::default());
        for (parent, node) in plan {
            if node.kind == xfile::FRAME {
                self.append_frame(parent, Some(&node.name))?;
            } else if node.kind == xfile::MESH {
                // A bare top-level mesh has its own unnamed identity frame.
                let owner = if parent == 0 { self.append_frame(0, None)? } else { parent };
                self.mesh(owner, node)?;
            } else if parent != 0 && node.kind == xfile::FRAME_TRANSFORM_MATRIX {
                // Last transform wins. Keep original FLOAT bits and ordering.
                let frame = self.links[parent].frame;
                checked_range(frame, 1, true)?;
                let matrix = node.data.as_ptr().cast::<D3DXMATRIX>().read_unaligned();
                addr_of_mut!((*frame).matrix).write_unaligned(matrix);
            } else {
                let slot = usize::from(parent != 0);
                self.user_data(slot, self.links[parent].frame.cast(), node)?;
            }
        }
        if self.root.is_null() {
            return Err(E_FAIL);
        }
        if self.root != self.links[0].last_child {
            // The wrapper is allocated last and owns the complete sibling
            // list. If allocation fails the original list is still intact.
            let wrapper = self.frame(None)?;
            addr_of_mut!((*wrapper).child).write_unaligned(self.root);
            self.root = wrapper;
        }
        Ok(())
    }
}

unsafe fn load(
    source: Source,
    options: u32,
    device: Object,
    allocator: Object,
    user: Object,
    tree: *mut Object,
    controller: *mut Object,
) -> HRESULT {
    let run = || -> Hr {
        checked_range(device.cast::<usize>(), 1, false)?;
        checked_range(allocator.cast::<usize>(), 1, false)?;
        if !user.is_null() {
            checked_range(user.cast::<usize>(), 1, false)?;
        }
        let mut builder = Builder {
            device,
            options,
            allocator,
            user,
            root: null_mut(),
            links: Vec::new(),
            storage: BTreeMap::new(),
        };
        builder.claim(tree)?;
        if !controller.is_null() {
            builder.claim(controller)?;
        }
        let bytes = source.bytes()?;
        let roots = xfile::mesh_document(&bytes)?;
        drop(bytes);
        builder.build(&roots, !controller.is_null())?;
        let animation =
            if controller.is_null() { None } else { xanimation::build(&roots, builder.root.cast())? };
        // User callbacks have run. Recheck both writable destinations
        // before publishing either result.
        checked_range(tree, 1, true)?;
        if !controller.is_null() {
            checked_range(controller, 1, true)?;
            controller.write_unaligned(animation.map_or(null_mut(), Interface::into_raw));
        }
        tree.write_unaligned(builder.root.cast());
        builder.root = null_mut();
        Ok(())
    };
    run().err().unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DXLoadMeshHierarchyFromXA(
    path: *const u8,
    options: u32,
    device: Object,
    allocator: Object,
    user: Object,
    tree: *mut Object,
    controller: *mut Object,
) -> HRESULT {
    load(Source::File(Name::Ansi(path)), options, device, allocator, user, tree, controller)
}

pub unsafe extern "win64" fn D3DXLoadMeshHierarchyFromXW(
    path: *const u16,
    options: u32,
    device: Object,
    allocator: Object,
    user: Object,
    tree: *mut Object,
    controller: *mut Object,
) -> HRESULT {
    load(Source::File(Name::Wide(path)), options, device, allocator, user, tree, controller)
}

pub unsafe extern "win64" fn D3DXLoadMeshHierarchyFromXInMemory(
    data: *const c_void,
    size: u32,
    options: u32,
    device: Object,
    allocator: Object,
    user: Object,
    tree: *mut Object,
    controller: *mut Object,
) -> HRESULT {
    load(Source::Memory(data.cast(), size as usize), options, device, allocator, user, tree, controller)
}

#[cfg(test)]
mod tests {
    use super::super::{frame::D3DXFrameFind, mesh_object::tests::TestDevice};
    use super::*;
    use crate::com::{com_call_add_ref, com_call_release, register_vtable_once};
    use std::ptr::{addr_of, dangling, dangling_mut};
    use std::sync::OnceLock;

    const MANAGED: u32 = 0x220;
    const FRAMES: &[u8] = br#"xof 0303txt 0032
Frame First {
  FrameTransformMatrix { 1.0,0.0,0.0,0.0, 0.0,1.0,0.0,0.0, 0.0,0.0,1.0,0.0, 0.0,0.0,2.0,1.0;; }
  Frame Left { Frame Lower {} }
  Frame Right {}
  FrameTransformMatrix { 1.0,0.0,0.0,0.0, 0.0,1.0,0.0,0.0, 0.0,0.0,1.0,0.0, 0.0,0.0,3.0,1.0;; }
}
Frame Second {}
"#;
    const GEOMETRY: &[u8] = br#"xof 0303txt 0032
Mesh { 3; 0.0;0.0;0.0;, 1.0;0.0;0.0;, 0.0;1.0;0.0;; 1;3;0,1,2;; }
"#;

    #[repr(C, packed)]
    struct Odd<T> {
        before: u8,
        value: T,
        after: u8,
    }
    impl<T> Odd<T> {
        fn new(value: T) -> Self {
            Self { before: 0xa5, value, after: 0x5a }
        }
        fn ptr(&mut self) -> *mut T {
            addr_of_mut!(self.value)
        }
        fn intact(&self) -> bool {
            self.before == 0xa5 && self.after == 0x5a
        }
    }

    #[repr(C)]
    struct Alloc {
        table: *const usize,
        frames: Vec<Box<Odd<Frame>>>,
        containers: Vec<Box<Odd<Container>>>,
        names: Vec<Option<Vec<u8>>>,
        destroyed: Vec<usize>,
        meshes_released: usize,
        fail_frame: usize,
        duplicate: bool,
        fail_mesh: bool,
        expects_texture: bool,
    }

    impl Alloc {
        fn new() -> Self {
            static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                [
                    make_frame as *const () as usize,
                    make_mesh as *const () as usize,
                    free_frame as *const () as usize,
                    free_mesh as *const () as usize,
                ]
            });
            Self {
                table,
                frames: Vec::new(),
                containers: Vec::new(),
                names: Vec::new(),
                destroyed: Vec::new(),
                meshes_released: 0,
                fail_frame: usize::MAX,
                duplicate: false,
                fail_mesh: false,
                expects_texture: false,
            }
        }
        fn ptr(&mut self) -> Object {
            (self as *mut Self).cast()
        }
        fn done(&self) {
            assert!(self.frames.iter().all(|p| p.intact()) && self.containers.iter().all(|p| p.intact()));
            assert_eq!(self.meshes_released, self.containers.len());
            assert_eq!(self.destroyed.len(), self.frames.len());
            for f in &self.frames {
                let p = addr_of!(f.value) as usize;
                assert_eq!(self.destroyed.iter().filter(|&&n| n == p).count(), 1);
            }
        }
    }

    unsafe extern "win64" fn make_frame(this: *mut Alloc, name: *const u8, out: *mut *mut Frame) -> HRESULT {
        let pool = &mut *this;
        if pool.frames.len() == pool.fail_frame {
            return E_OUTOFMEMORY;
        }
        if pool.duplicate && !pool.frames.is_empty() {
            out.write_unaligned(pool.frames[0].ptr());
            return S_OK;
        }
        let name = if name.is_null() {
            None
        } else {
            Some(std::ffi::CStr::from_ptr(name.cast()).to_bytes_with_nul().to_vec())
        };
        let frame = Frame { name: name.as_ref().map_or(null(), |s| s.as_ptr()), ..Frame::default() };
        let mut item = Box::new(Odd::new(frame));
        out.write_unaligned(item.ptr());
        pool.names.push(name);
        pool.frames.push(item);
        S_OK
    }

    unsafe extern "win64" fn free_frame(this: *mut Alloc, frame: *mut Frame) -> HRESULT {
        (*this).destroyed.push(frame as usize);
        S_OK
    }

    unsafe extern "win64" fn make_mesh(
        this: *mut Alloc,
        name: *const u8,
        data: *const MeshData,
        materials: Object,
        effects: Object,
        count: u32,
        adjacency: *const u32,
        skin: Object,
        out: *mut *mut Container,
    ) -> HRESULT {
        let pool = &mut *this;
        if pool.fail_mesh {
            return E_OUTOFMEMORY;
        }
        if name.is_null()
            || name.read_unaligned() != 0
            || data.is_null()
            || adjacency.is_null()
            || count != u32::from(pool.expects_texture)
            || skin.is_null()
            || out.is_null()
            || addr_of!((*data).kind).read_unaligned() != 1
            || (0..3).any(|i| adjacency.add(i).read_unaligned() != u32::MAX)
        {
            return E_FAIL;
        }
        if pool.expects_texture {
            if materials.is_null() || effects.is_null() {
                return E_FAIL;
            }
            let material = materials.cast::<u8>();
            let effect = effects.cast::<u8>();
            let texture = material.add(72).cast::<*const i8>().read_unaligned();
            let defaults = effect.add(16).cast::<*const u8>().read_unaligned();
            if material.add(64).cast::<f32>().read_unaligned() != 2.5
                || texture.is_null()
                || std::ffi::CStr::from_ptr(texture) != c"paint.dds"
                || effect.add(8).cast::<u32>().read_unaligned() != 6
                || defaults.is_null()
            {
                return E_FAIL;
            }
            let parameter = defaults.add(5 * 24);
            let key = parameter.cast::<*const i8>().read_unaligned();
            let value = parameter.add(16).cast::<*const i8>().read_unaligned();
            if key.is_null()
                || value.is_null()
                || std::ffi::CStr::from_ptr(key) != c"Texture0@Name"
                || std::ffi::CStr::from_ptr(value) != c"paint.dds"
            {
                return E_FAIL;
            }
        } else if !materials.is_null() || !effects.is_null() {
            return E_FAIL;
        }
        let mesh = addr_of!((*data).mesh).read_unaligned();
        if mesh.is_null() {
            return E_FAIL;
        }
        com_call_add_ref(mesh);
        com_call_add_ref(skin);
        let mut item = Box::new(Odd::new(Container {
            kind: 1,
            mesh,
            skin_info: skin,
            num_materials: count,
            ..Container::default()
        }));
        out.write_unaligned(item.ptr());
        pool.containers.push(item);
        S_OK
    }

    unsafe extern "win64" fn free_mesh(this: *mut Alloc, container: *mut Container) -> HRESULT {
        let data = container.read_unaligned();
        com_call_release(data.mesh);
        com_call_release(data.skin_info);
        (*this).meshes_released += 1;
        S_OK
    }

    unsafe fn memory(
        bytes: &[u8],
        device: Object,
        allocator: Object,
        out: *mut Object,
        controller: *mut Object,
    ) -> HRESULT {
        D3DXLoadMeshHierarchyFromXInMemory(
            bytes.as_ptr().cast(),
            bytes.len() as u32,
            MANAGED,
            device,
            allocator,
            null_mut(),
            out,
            controller,
        )
    }

    #[test]
    fn repeated_transforms_and_ordered_children_are_built_in_application_storage() {
        unsafe {
            let mut device = TestDevice::new();
            let mut pool = Alloc::new();
            let mut out = Odd::new(dangling_mut());
            let mut controller = Odd::new(dangling_mut());
            let mut bytes = vec![0xa5];
            bytes.extend_from_slice(FRAMES);
            assert_eq!(memory(&bytes[1..], device.ptr(), pool.ptr(), out.ptr(), controller.ptr()), S_OK);
            let root = out.ptr().read_unaligned();
            assert!(out.intact() && controller.intact());
            assert!(controller.ptr().read_unaligned().is_null());
            assert_eq!(
                pool.names.iter().map(|s| s.as_deref()).collect::<Vec<_>>(),
                [
                    Some(&b"First\0"[..]),
                    Some(&b"Left\0"[..]),
                    Some(&b"Lower\0"[..]),
                    Some(&b"Right\0"[..]),
                    Some(&b"Second\0"[..]),
                    None
                ]
            );
            let wrapper = root.cast::<Frame>().read_unaligned();
            assert!(wrapper.name.is_null() && wrapper.sibling.is_null());
            assert_eq!(wrapper.matrix, D3DXMATRIX::identity());
            let first = wrapper.child.read_unaligned();
            assert_eq!(first.matrix.m[3], [0.0, 0.0, 3.0, 1.0]);
            assert_eq!(first.sibling, pool.frames[4].ptr());
            let left = first.child.read_unaligned();
            assert_eq!(left.sibling, pool.frames[3].ptr());
            assert_eq!(left.child, pool.frames[2].ptr());
            assert_eq!(D3DXFrameFind(root, c"Lower".as_ptr().cast()), left.child.cast());
            assert_eq!(D3DXFrameDestroy(root, pool.ptr()), S_OK);
            pool.done();
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    #[test]
    fn allocator_failure_or_alias_rolls_back_without_publishing_partial_trees() {
        unsafe {
            let mut device = TestDevice::new();
            for at in 0..=5 {
                let mut pool = Alloc::new();
                pool.fail_frame = at;
                let mut out = dangling_mut();
                let mut controller = dangling_mut();
                assert_eq!(memory(FRAMES, device.ptr(), pool.ptr(), &mut out, &mut controller), E_FAIL);
                assert_eq!((out, controller), (dangling_mut(), dangling_mut()));
                assert_eq!(pool.frames.len(), at);
                pool.done();
            }
            let mut pool = Alloc::new();
            pool.duplicate = true;
            let mut out = dangling_mut();
            assert_eq!(memory(FRAMES, device.ptr(), pool.ptr(), &mut out, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(out, dangling_mut());
            pool.done();
        }
    }

    #[test]
    fn bare_mesh_delivers_all_nine_callback_arguments_and_owned_references() {
        unsafe {
            let mut device = TestDevice::new();
            for fail in [true, false] {
                let mut pool = Alloc::new();
                pool.fail_mesh = fail;
                let mut out = dangling_mut();
                let hr = memory(GEOMETRY, device.ptr(), pool.ptr(), &mut out, null_mut());
                if fail {
                    assert_eq!(hr, E_OUTOFMEMORY);
                    assert_eq!(out, dangling_mut());
                } else {
                    assert_eq!(hr, S_OK);
                    let root = out.cast::<Frame>().read_unaligned();
                    assert!(root.name.is_null());
                    assert_eq!(root.matrix, D3DXMATRIX::identity());
                    assert_eq!(root.meshes, pool.containers[0].ptr());
                    let first = root.meshes.read_unaligned();
                    assert_eq!(first.kind, 1);
                    assert!(first.next.is_null());
                    // ID3DXBaseMesh::GetNumFaces and GetNumVertices
                    for (slot, expected) in [(4, 1), (5, 3)] {
                        let call = checked_method(first.mesh, slot).unwrap();
                        assert_eq!(
                            crate::call_guest8(call, first.mesh as u64, 0, 0, 0, 0, 0, 0, 0) as u32,
                            expected
                        );
                    }
                    assert_eq!(D3DXFrameDestroy(out, pool.ptr()), S_OK);
                }
                pool.done();
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
        }
    }

    const E_ABORT: HRESULT = 0x80004004u32 as i32;
    const EXTRA: &[u8] = br#"xof 0303txt 0032
template ProbeTag { <C1234567-ABCD-4000-8000-123456789ABC> DWORD code; }
ProbeTag {1;}
Frame Root {
  ProbeTag {2;}
  Mesh {
    3; 0.0;0.0;0.0;,1.0;0.0;0.0;,0.0;1.0;0.0;;
    1;3;0,1,2;;
    MeshTextureCoords {3;0.0;0.0;,1.0;0.0;,0.0;1.0;;}
    ProbeTag {3;}
  }
  Frame Leaf {}
  ProbeTag {4;}
}
"#;

    #[repr(C)]
    struct Loader {
        table: *const usize,
        fail_at: u32,
        seen: Vec<u32>,
        retained: Vec<Interface>,
    }

    impl Loader {
        fn new(fail_at: u32) -> Self {
            static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                [
                    top_data as *const () as usize,
                    frame_data as *const () as usize,
                    mesh_data as *const () as usize,
                ]
            });
            Self { table, fail_at, seen: Vec::new(), retained: Vec::new() }
        }

        unsafe fn code(file: &Interface) -> Hr<u32> {
            let mut kind = crate::com::Guid::ZERO;
            file.request(8, [addr_of_mut!(kind) as u64])?;
            if kind != crate::com::guid("c1234567-abcd-4000-8000-123456789abc") {
                return Err(E_FAIL);
            }
            let mut length = 0usize;
            let mut bytes: *const u32 = null();
            file.request(6, [addr_of_mut!(length) as u64, addr_of_mut!(bytes) as u64])?;
            let code = if length == 4 && !bytes.is_null() { Ok(bytes.read_unaligned()) } else { Err(E_FAIL) };
            file.request(7, [])?;
            code
        }

        unsafe fn record(&mut self, file: Object, expected: u32) -> Hr {
            let file = Interface::retain(file)?;
            let code = Self::code(&file)?;
            if code != expected {
                return Err(E_FAIL);
            }
            self.seen.push(code);
            self.retained.push(file);
            if code == self.fail_at {
                Err(E_ABORT)
            } else {
                Ok(())
            }
        }
    }

    unsafe extern "win64" fn top_data(this: *mut Loader, file: Object) -> HRESULT {
        (*this).record(file, 1).err().unwrap_or(S_OK)
    }

    unsafe extern "win64" fn frame_data(this: *mut Loader, frame: *const Frame, file: Object) -> HRESULT {
        if frame.is_null() {
            return E_FAIL;
        }
        let frame = frame.read_unaligned();
        let code = match (frame.meshes.is_null(), frame.child.is_null()) {
            (true, true) => 2,
            (false, false) => 4,
            _ => return E_FAIL,
        };
        (*this).record(file, code).err().unwrap_or(S_OK)
    }

    unsafe extern "win64" fn mesh_data(
        this: *mut Loader,
        container: *const Container,
        file: Object,
    ) -> HRESULT {
        if container.is_null() || container.read_unaligned().mesh.is_null() {
            return E_FAIL;
        }
        (*this).record(file, 3).err().unwrap_or(S_OK)
    }

    #[test]
    fn extra_data_is_retainable_and_callback_failures_release_the_partial_tree() {
        unsafe {
            let mut device = TestDevice::new();
            for fail in 0..=4 {
                let mut pool = Alloc::new();
                let mut user = Loader::new(fail);
                let mut out = dangling_mut();
                let mut controller = dangling_mut();
                let hr = D3DXLoadMeshHierarchyFromXInMemory(
                    EXTRA.as_ptr().cast(),
                    EXTRA.len() as u32,
                    MANAGED,
                    device.ptr(),
                    pool.ptr(),
                    addr_of_mut!(user).cast(),
                    &mut out,
                    &mut controller,
                );
                if fail != 0 {
                    assert_eq!(hr, E_ABORT);
                    assert_eq!((out, controller), (dangling_mut(), dangling_mut()));
                    assert_eq!(user.seen, (1..=fail).collect::<Vec<_>>());
                } else {
                    assert_eq!(hr, S_OK);
                    assert!(controller.is_null());
                    assert_eq!(user.seen, [1, 2, 3, 4]);
                    assert_eq!(D3DXFrameDestroy(out, pool.ptr()), S_OK);
                }
                // Lock the same objects after the loader has dropped every
                // document and COM reference it held.
                for (file, &seen) in user.retained.iter().zip(&user.seen) {
                    assert_eq!(Loader::code(file), Ok(seen));
                }
                pool.done();
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
        }
    }

    #[test]
    fn missing_mesh_callbacks_release_owned_buffers_and_previous_frames() {
        unsafe {
            let mut device = TestDevice::new();
            for omit_destructor in [false, true] {
                let mut pool = Alloc::new();
                let mut user = Loader::new(0);
                // The first two callbacks succeed before we reach the
                // missing LoadMeshChildData or DestroyMeshContainer.
                let mut allocator_slots = pool.table.cast::<[usize; 4]>().read_unaligned();
                let mut loader_slots = user.table.cast::<[usize; 3]>().read_unaligned();
                if omit_destructor {
                    allocator_slots[3] = 0;
                } else {
                    loader_slots[2] = 0;
                }
                pool.table = allocator_slots.as_ptr();
                user.table = loader_slots.as_ptr();
                let mut out = dangling_mut();
                let hr = D3DXLoadMeshHierarchyFromXInMemory(
                    EXTRA.as_ptr().cast(),
                    EXTRA.len() as u32,
                    MANAGED,
                    device.ptr(),
                    pool.ptr(),
                    addr_of_mut!(user).cast(),
                    &mut out,
                    null_mut(),
                );
                assert_eq!(hr, D3DERR_INVALIDCALL);
                assert_eq!(out, dangling_mut());
                assert_eq!(user.seen, [1, 2]);
                assert_eq!(pool.frames.len(), 1);
                assert_eq!(pool.containers.len(), usize::from(!omit_destructor));
                pool.done();
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
        }
    }

    #[test]
    fn referenced_frames_create_distinct_subtrees_with_independent_mesh_owners() {
        let input = br#"xof 0303txt 0032
Frame Shared { Mesh {3;0.0;0.0;0.0;,1.0;0.0;0.0;,0.0;1.0;0.0;;1;3;0,1,2;;} }
Frame Owner { {Shared} {Shared} }
"#;
        unsafe {
            let mut device = TestDevice::new();
            let mut pool = Alloc::new();
            let mut out = null_mut();
            assert_eq!(memory(input, device.ptr(), pool.ptr(), &mut out, null_mut()), S_OK);
            assert_eq!((pool.frames.len(), pool.containers.len()), (5, 3));
            let original = out.cast::<Frame>().read_unaligned().child;
            let owner = original.read_unaligned().sibling;
            let first = owner.read_unaligned().child;
            let second = first.read_unaligned().sibling;
            assert_eq!(original, pool.frames[0].ptr());
            assert_eq!(owner, pool.frames[1].ptr());
            assert_eq!(first, pool.frames[2].ptr());
            assert_eq!(second, pool.frames[3].ptr());
            for (i, frame) in [original, first, second].into_iter().enumerate() {
                assert_eq!(frame.read_unaligned().meshes, pool.containers[i].ptr());
            }
            assert_eq!(D3DXFrameDestroy(out, pool.ptr()), S_OK);
            pool.done();
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    #[test]
    fn empty_mesh_does_not_allocate_and_mesh_siblings_are_ordered() {
        let input = br#"xof 0303txt 0032
Frame Parent {
  Mesh {0;;0;; MeshNormals {0;;0;;}}
  Mesh {3;0.0;0.0;0.0;,1.0;0.0;0.0;,0.0;1.0;0.0;;1;3;0,1,2;;}
  Mesh {3;0.0;0.0;0.0;,1.0;0.0;0.0;,0.0;1.0;0.0;;1;3;0,1,2;;}
}
"#;
        unsafe {
            let mut device = TestDevice::new();
            let mut pool = Alloc::new();
            let mut out = null_mut();
            assert_eq!(memory(input, device.ptr(), pool.ptr(), &mut out, null_mut()), S_OK);
            assert_eq!(pool.containers.len(), 2);
            let root = out.cast::<Frame>().read_unaligned();
            assert_eq!(root.meshes, pool.containers[0].ptr());
            let second = root.meshes.read_unaligned().next;
            assert_eq!(second, pool.containers[1].ptr());
            assert!(second.read_unaligned().next.is_null());
            assert_eq!(D3DXFrameDestroy(out, pool.ptr()), S_OK);
            pool.done();
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    #[test]
    fn material_arrays_and_skin_bones_reach_the_allocator() {
        let input = br#"xof 0303txt 0032
Frame Bone {
  Mesh {
    3;0.0;0.0;0.0;,1.0;0.0;0.0;,0.0;1.0;0.0;;
    1;3;0,1,2;;
    MeshMaterialList {
      1;1;0;;
      Material {1.0;0.0;0.0;1.0;;2.5;0.0;1.0;0.0;;0.0;0.0;0.0;;TextureFilename {"paint.dds";}}
    }
    XSkinMeshHeader {1;1;1;}
    SkinWeights {
      "Bone";3;0,1,2;1.0,1.0,1.0;
      1.0,0.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,2.0,1.0;;
    }
  }
}
"#;
        unsafe {
            let mut device = TestDevice::new();
            let mut pool = Alloc::new();
            pool.expects_texture = true;
            let mut out = null_mut();
            assert_eq!(memory(input, device.ptr(), pool.ptr(), &mut out, null_mut()), S_OK);
            let mesh = out.cast::<Frame>().read_unaligned().meshes.read_unaligned();
            assert_eq!(mesh.num_materials, 1);
            let skin = mesh.skin_info;
            let query = |slot| {
                crate::call_guest8(checked_method(skin, slot).unwrap(), skin as u64, 0, 0, 0, 0, 0, 0, 0)
            };
            assert_eq!(query(9) as u32, 1); // GetNumBones
            assert_eq!(query(5) as u32, 3); // GetNumBoneInfluences
            let name = query(15) as *const i8;
            assert!(!name.is_null());
            assert_eq!(std::ffi::CStr::from_ptr(name), c"Bone");
            let offset = query(17) as *const D3DXMATRIX;
            assert!(!offset.is_null());
            assert_eq!(offset.read_unaligned().m[3], [0.0, 0.0, 2.0, 1.0]);
            assert_eq!(D3DXFrameDestroy(out, pool.ptr()), S_OK);
            pool.done();
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    #[test]
    fn animated_results_bind_real_frame_matrices_and_filter_consumed_templates() {
        let input = br#"xof 0303txt 0032
template ProbeTag { <C1234567-ABCD-4000-8000-123456789ABC> DWORD code; }
ProbeTag {1;}
AnimTicksPerSecond {10;}
Frame Parent { Frame Joint {} }
AnimationSet Motion {
  Animation { {Joint} AnimationKey {2;2;0;3;1.0,2.0,3.0;;,10;3;11.0,6.0,3.0;;;} }
}
"#;
        unsafe {
            let mut device = TestDevice::new();
            let mut pool = Alloc::new();
            let mut user = Loader::new(0);
            let mut tree = Odd::new(null_mut());
            let mut animation = Odd::new(null_mut());
            let hr = D3DXLoadMeshHierarchyFromXInMemory(
                input.as_ptr().cast(),
                input.len() as u32,
                MANAGED,
                device.ptr(),
                pool.ptr(),
                addr_of_mut!(user).cast(),
                tree.ptr(),
                animation.ptr(),
            );
            assert_eq!(hr, S_OK);
            assert_eq!(user.seen, [1]);
            assert!(tree.intact() && animation.intact());
            let root = tree.ptr().read_unaligned();
            let controller = Interface::adopt(animation.ptr().read_unaligned()).unwrap();
            let joint = D3DXFrameFind(root, c"Joint".as_ptr().cast()).cast::<Frame>();
            assert!(!joint.is_null());
            let advance = checked_method(controller.ptr(), 13).unwrap();
            let (hr, _) = crate::call_guest8_xmm(
                advance,
                controller.ptr() as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                [0, 0.5f64.to_bits() as u128, 0, 0],
            );
            assert_eq!(hr as HRESULT, S_OK);
            assert_eq!(joint.read_unaligned().matrix.m[3], [6.0, 4.0, 3.0, 1.0]);
            assert_eq!(root.cast::<Frame>().read_unaligned().matrix, D3DXMATRIX::identity());
            drop(controller);
            assert_eq!(D3DXFrameDestroy(root, pool.ptr()), S_OK);
            pool.done();
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    #[test]
    fn malformed_calls_and_controller_requests_leave_outputs_intact() {
        unsafe {
            let mut device = TestDevice::new();
            let mut pool = Alloc::new();
            let mut out = dangling_mut();
            let mut controller = dangling_mut();
            let dev = device.ptr();
            let alloc = pool.ptr();
            assert_eq!(memory(FRAMES, null_mut(), alloc, &mut out, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(memory(FRAMES, dev, null_mut(), &mut out, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(memory(FRAMES, dev, alloc, null_mut(), null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(memory(FRAMES, dev, alloc, dangling_mut(), null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(memory(FRAMES, dev, alloc, &mut out, &mut out), D3DERR_INVALIDCALL);
            assert_eq!(memory(FRAMES, dev, alloc, alloc.cast(), null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(memory(FRAMES, dev, alloc, &mut out, dev.cast()), D3DERR_INVALIDCALL);
            assert_eq!(memory(&[], dev, alloc, &mut out, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(
                D3DXLoadMeshHierarchyFromXInMemory(
                    dangling(),
                    1,
                    0,
                    dev,
                    alloc,
                    null_mut(),
                    &mut out,
                    null_mut()
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXLoadMeshHierarchyFromXInMemory(
                    dangling(),
                    MAX_BYTES as u32 + 1,
                    0,
                    dev,
                    alloc,
                    null_mut(),
                    &mut out,
                    null_mut()
                ),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(
                D3DXLoadMeshHierarchyFromXA(null(), 0, dev, alloc, null_mut(), &mut out, null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXLoadMeshHierarchyFromXW(null(), 0, dev, alloc, null_mut(), &mut out, null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                memory(
                    b"xof 0303txt 0032\nFrame F {} AnimationSet Move {}",
                    dev,
                    alloc,
                    &mut out,
                    &mut controller
                ),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(pool.frames.len(), 1);
            pool.done();
            assert_eq!((out, controller), (dangling_mut(), dangling_mut()));
            assert_eq!(
                memory(
                    b"xof 0303txt 0032\nFrame F {AnimationSet Nested {}}",
                    dev,
                    alloc,
                    &mut out,
                    &mut controller
                ),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(pool.frames.len(), 1);
            assert_eq!((out, controller), (dangling_mut(), dangling_mut()));
        }
    }

    #[test]
    fn file_variants_use_mounted_guest_files_and_odd_wide_input() {
        use crate::misc::dbghelp::paths_local::tests::{Fixture, ROOT};
        let f = Fixture::new();
        f.file("hierarchy/model.x", b"xof 0303txt 0032\nFrame Box01 {}");
        unsafe {
            let mut device = TestDevice::new();
            let mut pool = Alloc::new();
            let name = format!(r"{ROOT}\hierarchy\model.x");
            let narrow = u8::encode(&name);
            let mut wide = vec![0xa5];
            wide.extend(u16::encode(&name).into_iter().flat_map(u16::to_le_bytes));
            for ansi in [true, false] {
                let mut out = null_mut();
                let hr = if ansi {
                    D3DXLoadMeshHierarchyFromXA(
                        narrow.as_ptr(),
                        MANAGED,
                        device.ptr(),
                        pool.ptr(),
                        null_mut(),
                        &mut out,
                        null_mut(),
                    )
                } else {
                    D3DXLoadMeshHierarchyFromXW(
                        wide.as_ptr().add(1).cast(),
                        MANAGED,
                        device.ptr(),
                        pool.ptr(),
                        null_mut(),
                        &mut out,
                        null_mut(),
                    )
                };
                assert_eq!(hr, S_OK);
                assert_eq!(D3DXFrameFind(out, c"Box01".as_ptr().cast()), out);
                assert_eq!(D3DXFrameDestroy(out, pool.ptr()), S_OK);
            }
            pool.done();
            let mut out = dangling_mut();
            let missing = u8::encode(&format!(r"{ROOT}\missing.x"));
            assert_eq!(
                D3DXLoadMeshHierarchyFromXA(
                    missing.as_ptr(),
                    0,
                    device.ptr(),
                    pool.ptr(),
                    null_mut(),
                    &mut out,
                    null_mut()
                ),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(out, dangling_mut());
        }
    }

    #[test]
    fn hierarchy_signatures_resolve_across_d3dx9_aliases() {
        type Load<T> = unsafe extern "win64" fn(
            *const T,
            u32,
            Object,
            Object,
            Object,
            *mut Object,
            *mut Object,
        ) -> HRESULT;
        type Memory = unsafe extern "win64" fn(
            *const c_void,
            u32,
            u32,
            Object,
            Object,
            Object,
            *mut Object,
            *mut Object,
        ) -> HRESULT;
        let a: Load<u8> = D3DXLoadMeshHierarchyFromXA;
        let w: Load<u16> = D3DXLoadMeshHierarchyFromXW;
        let m: Memory = D3DXLoadMeshHierarchyFromXInMemory;
        for version in 24..=43 {
            let dll = format!("d3dx9_{version}.dll");
            for (name, ptr) in [
                ("D3DXLoadMeshHierarchyFromXA", a as *const ()),
                ("D3DXLoadMeshHierarchyFromXW", w as *const ()),
                ("D3DXLoadMeshHierarchyFromXInMemory", m as *const ()),
            ] {
                assert_eq!(crate::lookup(&dll, name), Some(ptr), "{dll}!{name}");
            }
        }
    }
}
