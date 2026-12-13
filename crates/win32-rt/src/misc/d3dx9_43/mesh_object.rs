// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/mesh.c and include/d3dx9mesh.h.
// Copyright (C) 2005 Henri Verbeet, 2006 Ivan Gyurdiev, 2009 David Adam,
// 2010 Tony Wasserka, 2011 Dylan Smith, 2011 Michael Mc Donnell,
// 2013 Christian Costa. See LICENSE-LGPL-2.1.
//! ID3DXMesh holds a declaration, vertex and index buffers from the supplied
//! IDirect3DDevice9. All device and buffer methods use the Win64 dispatcher.
//! CPU transforms snapshot inputs, then publish completed replacements.

use super::{
    adjacency, checked_method, checked_range as check, math,
    mesh::{Layout, TYPE_SIZE},
    mesh_cpu, D3DERR_INVALIDCALL, D3DVERTEXELEMENT9 as Element, D3DXVECTOR3 as Vec3,
};
use crate::com::{guid, name_iid, register_vtable_once, Guid, IID_IUnknown};
use crate::types::{E_FAIL, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

const IID_BASE: Guid = guid("7ed943dd-52e8-40b5-a8d8-76685c406330");
const IID_MESH: Guid = guid("4020e5c2-1403-4929-883f-e2e849fac195");
const INDEX32: u32 = 1;
const SHARE: u32 = 0x1000;
const READONLY: u32 = 0x10;
const UNUSED: u32 = u32::MAX;
// D3D9 device::dev_create_{vertex,index}_buffer bounds the allocation
// independently of the advertised DWORD size.
pub(super) const MAX_BUFFER: usize = 256 * 1024 * 1024;

type Object = *mut c_void;
type Hr<T = ()> = Result<T, HRESULT>;

fn run(action: impl FnOnce() -> Hr) -> HRESULT {
    action().err().unwrap_or(S_OK)
}

fn reserve<T>(len: usize) -> Hr<Vec<T>> {
    if len > MAX_BUFFER / size_of::<T>() {
        return Err(E_OUTOFMEMORY);
    }
    let mut result = Vec::new();
    result.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    Ok(result)
}

fn copy<T: Copy>(input: &[T]) -> Hr<Vec<T>> {
    let mut result = reserve(input.len())?;
    result.extend_from_slice(input);
    Ok(result)
}

unsafe fn read_array<T: Copy>(data: *const T, count: usize) -> Hr<Vec<T>> {
    check(data, count, false)?;
    let mut result = reserve(count)?;
    for i in 0..count {
        result.push(data.add(i).read_unaligned());
    }
    Ok(result)
}

unsafe fn write_array<T: Copy>(dst: *mut T, data: &[T]) -> Hr {
    check(dst, data.len(), true)?;
    for (i, &v) in data.iter().enumerate() {
        dst.add(i).write_unaligned(v);
    }
    Ok(())
}

fn extent(count: u32, stride: usize) -> Hr<usize> {
    let size = (count as usize)
        .checked_mul(stride)
        .ok_or(D3DERR_INVALIDCALL)?;
    if size == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    if size > MAX_BUFFER {
        return Err(E_OUTOFMEMORY);
    }
    Ok(size)
}

fn triangle_size(options: u32) -> usize {
    if options & INDEX32 == 0 {
        6
    } else {
        12
    }
}

// Own one COM reference. Remember its Release method, so a stale object
// cannot redirect teardown through a different vtable.
pub(in crate::misc) struct Interface {
    address: usize,
    release: usize,
}

impl Interface {
    pub(super) fn into_raw(self) -> Object {
        let ptr = self.ptr();
        std::mem::forget(self);
        ptr
    }

    pub(in crate::misc) fn ptr(&self) -> Object {
        self.address as Object
    }

    pub(super) unsafe fn adopt(raw: Object) -> Hr<Self> {
        if raw.is_null() {
            return Err(E_FAIL);
        }
        let release = checked_method(raw, 2)?;
        Ok(Self {
            address: raw as usize,
            release,
        })
    }

    pub(in crate::misc) unsafe fn retain(raw: Object) -> Hr<Self> {
        let release = checked_method(raw, 2)?;
        let addref = checked_method(raw, 1)?;
        let refs = crate::call_guest8(addref, raw as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
        if refs == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Self {
            address: raw as usize,
            release,
        })
    }

    unsafe fn verify(&self) -> Hr {
        if checked_method(self.ptr(), 2)? != self.release {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(())
    }

    pub(super) unsafe fn give(&self, out: *mut Object) -> Hr {
        check(out, 1, true)?;
        self.verify()?;
        let retained = Self::retain(self.ptr())?;
        check(out, 1, true)?;
        out.write_unaligned(retained.into_raw());
        Ok(())
    }

    pub(super) unsafe fn request<const N: usize>(&self, slot: usize, args: [u64; N]) -> Hr {
        self.verify()?;
        let entry = checked_method(self.ptr(), slot)?;
        let mut a = [0u64; 7];
        a.get_mut(..N)
            .ok_or(D3DERR_INVALIDCALL)?
            .copy_from_slice(&args);
        let hr = crate::call_guest8(
            entry,
            self.address as u64,
            a[0],
            a[1],
            a[2],
            a[3],
            a[4],
            a[5],
            a[6],
        ) as HRESULT;
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }

    unsafe fn declaration(&self, layout: &Layout) -> Hr<Self> {
        let mut result = null_mut();
        self.request(
            86,
            [layout.elements.as_ptr() as u64, addr_of_mut!(result) as u64],
        )?;
        Self::adopt(result)
    }

    pub(super) unsafe fn create_buffer(
        &self,
        index: bool,
        size: usize,
        options: u32,
        fvf: u32,
    ) -> Hr<Self> {
        let (usage, pool) = buffer_options(index, options);
        let format = if !index {
            fvf
        } else if options & INDEX32 == 0 {
            101
        } else {
            102
        };
        let mut result = null_mut();
        self.request(
            if index { 27 } else { 26 },
            [
                size as u64,
                usage as u64,
                format as u64,
                pool as u64,
                addr_of_mut!(result) as u64,
                0,
            ],
        )?;
        Self::adopt(result)
    }

    pub(super) unsafe fn lock(&self, size: usize, flags: u32) -> Hr<*mut u8> {
        let mut data = null_mut::<u8>();
        checked_method(self.ptr(), 12)?;
        self.request(11, [0, 0, addr_of_mut!(data) as u64, flags as u64])?;
        let result = check(data, size, flags & READONLY == 0);
        if result.is_err() {
            let _ = self.request(12, []);
        }
        result?;
        Ok(data)
    }

    unsafe fn locked<T>(
        &self,
        size: usize,
        flags: u32,
        action: impl FnOnce(*mut u8) -> Hr<T>,
    ) -> Hr<T> {
        let data = self.lock(size, flags)?;
        let result = action(data);
        let unlocked = self.request(12, []);
        let value = result?;
        unlocked?;
        Ok(value)
    }

    pub(super) unsafe fn read_bytes(&self, size: usize) -> Hr<Vec<u8>> {
        self.locked(size, READONLY, |p| {
            copy(std::slice::from_raw_parts(p, size))
        })
    }

    pub(super) unsafe fn fill(&self, bytes: &[u8]) -> Hr {
        self.locked(bytes.len(), 0, |data| {
            std::ptr::copy(bytes.as_ptr(), data, bytes.len());
            Ok(())
        })
    }
}

impl Drop for Interface {
    fn drop(&mut self) {
        unsafe {
            if self.verify().is_ok() {
                crate::call_guest8(self.release, self.address as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

// D3DXMESH_* pool and usage flags map independently for VB and IB.
fn buffer_options(index: bool, options: u32) -> (u32, u32) {
    let flags = (options >> if index { 8 } else { 4 }) & 15;
    let pool = if flags & 1 != 0 {
        2
    } else if flags & 2 != 0 {
        1
    } else {
        0
    };
    let mut usage = (options & 0xe) << 4;
    if flags & 4 != 0 {
        usage |= 8;
    }
    if flags & 8 != 0 {
        usage |= 0x200;
    }
    if options & 0x4000 != 0 {
        usage |= 0x100;
    }
    if options & (if index { 0x10000 } else { 0x8000 }) != 0 {
        usage |= 0x10;
    }
    (usage, pool)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::misc) struct Range {
    pub(in crate::misc) id: u32,
    pub(in crate::misc) first_face: u32,
    pub(in crate::misc) faces: u32,
    pub(in crate::misc) first_vertex: u32,
    pub(in crate::misc) vertices: u32,
}
const _: () = assert!(size_of::<Range>() == 20);

#[derive(Clone)]
struct Buffers {
    vertices: u32,
    layout: Layout,
    declaration: Option<Arc<Interface>>,
    vertex: Arc<Interface>,
    index: Arc<Interface>,
}

impl Buffers {
    unsafe fn triangles(&self, faces: u32, options: u32) -> Hr<Vec<[u32; 3]>> {
        let size = extent(faces, triangle_size(options))?;
        self.index.locked(size, READONLY, |p| {
            mesh_cpu::read_triangles(p.cast(), faces, self.vertices, options & INDEX32 != 0)
        })
    }

    unsafe fn positions(&self) -> Hr<Vec<Vec3>> {
        let position = self
            .layout
            .attributes()
            .iter()
            .find(|e| {
                e.usage == 0 && e.usage_index == 0 && e.method == 0 && matches!(e.elem_type, 2 | 3)
            })
            .ok_or(D3DERR_INVALIDCALL)?;
        let stride = self.layout.stride;
        let size = extent(self.vertices, stride)?;
        self.vertex.locked(size, READONLY, |p| {
            let mut result = reserve(self.vertices as usize)?;
            for i in 0..self.vertices as usize {
                result.push(
                    p.add(i * stride + position.offset as usize)
                        .cast::<Vec3>()
                        .read_unaligned(),
                );
            }
            Ok(result)
        })
    }
}

struct Data {
    buffers: Buffers,
    attributes: Vec<u32>,
    table: Vec<Range>,
    // Vertex, index, attribute buffer. In-flight Lock and Unlock calls
    // also pin the corresponding storage against optimization.
    locks: [u32; 3],
    pending: [bool; 2],
    changing: bool,
}

struct Mesh {
    faces: u32,
    options: u32,
    fvf: u32,
    data: Mutex<Data>,
    device: Interface,
}

impl Mesh {
    unsafe fn create(
        faces: u32,
        vertices: u32,
        options: u32,
        layout: Layout,
        device: Object,
        shared: Option<Arc<Interface>>,
    ) -> Hr<Self> {
        if options & 0xfffe_3000 != 0 || layout.count >= 64 {
            return Err(D3DERR_INVALIDCALL);
        }
        let vertex_size = extent(vertices, layout.stride)?;
        let index_size = extent(faces, triangle_size(options))?;
        let mut attributes = reserve(faces as usize)?;
        attributes.resize(faces as usize, 0);
        let device = Interface::retain(device)?;
        let declaration = Arc::new(device.declaration(&layout)?);
        let vertex = match shared {
            Some(shared) => shared,
            None => Arc::new(device.create_buffer(false, vertex_size, options, layout.fvf)?),
        };
        let index = Arc::new(device.create_buffer(true, index_size, options, 0)?);
        let buffers = Buffers {
            vertices,
            layout,
            declaration: Some(declaration),
            vertex,
            index,
        };
        Ok(Self {
            faces,
            options,
            fvf: layout.fvf,
            data: Mutex::new(Data {
                buffers,
                attributes,
                table: Vec::new(),
                locks: [0; 3],
                pending: [false; 2],
                changing: false,
            }),
            device,
        })
    }

    fn data(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn snapshot(&self) -> Hr<Buffers> {
        let data = self.data();
        if data.changing || data.locks.iter().any(|&v| v != 0) {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(data.buffers.clone())
    }

    unsafe fn lock_buffer(&self, index: bool, flags: u32, out: *mut Object) -> Hr {
        check(out, 1, true)?;
        let slot = index as usize;
        let (buffer, size) = {
            let mut data = self.data();
            if data.changing || data.pending[slot] {
                return Err(D3DERR_INVALIDCALL);
            }
            let b = &data.buffers;
            let pair = if index {
                (
                    b.index.clone(),
                    extent(self.faces, triangle_size(self.options))?,
                )
            } else {
                (b.vertex.clone(), extent(b.vertices, b.layout.stride)?)
            };
            data.locks[slot] = data.locks[slot].checked_add(1).ok_or(D3DERR_INVALIDCALL)?;
            data.pending[slot] = true;
            pair
        };
        let result = buffer.lock(size, flags).and_then(|ptr| {
            if let Err(e) = check(out, 1, true) {
                let _ = buffer.request(12, []);
                return Err(e);
            }
            out.write_unaligned(ptr.cast());
            Ok(())
        });
        let mut data = self.data();
        data.pending[slot] = false;
        if result.is_err() {
            data.locks[slot] -= 1;
        }
        result
    }

    unsafe fn unlock_buffer(&self, index: bool) -> Hr {
        let slot = index as usize;
        let buffer = {
            let mut data = self.data();
            if data.changing || data.pending[slot] || data.locks[slot] == 0 {
                return Err(D3DERR_INVALIDCALL);
            }
            data.pending[slot] = true;
            if index {
                data.buffers.index.clone()
            } else {
                data.buffers.vertex.clone()
            }
        };
        let result = buffer.request(12, []);
        let mut data = self.data();
        data.pending[slot] = false;
        data.locks[slot] -= 1;
        result
    }
}

// IDs are opaque COM interface pointers. A live table prevents a forged
// vtable pointer or a method on a released object reaching Rust state.
// An Arc snapshot keeps the mesh alive if a device callback releases it.
struct Entry {
    _interface: Box<usize>,
    refs: u32,
    object: Arc<Mesh>,
}

fn objects() -> MutexGuard<'static, HashMap<usize, Entry>> {
    static OBJECTS: OnceLock<Mutex<HashMap<usize, Entry>>> = OnceLock::new();
    OBJECTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn object(this: Object) -> Hr<Arc<Mesh>> {
    objects()
        .get(&(this as usize))
        .map(|v| v.object.clone())
        .ok_or(D3DERR_INVALIDCALL)
}

unsafe fn publish(mesh: Mesh, out: *mut Object) -> Hr {
    check(out, 1, true)?;
    let mut header = Box::new(vtable() as usize);
    let address = addr_of_mut!(*header) as usize;
    let mut map = objects();
    map.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    map.insert(
        address,
        Entry {
            _interface: header,
            refs: 1,
            object: Arc::new(mesh),
        },
    );
    out.write_unaligned(address as Object);
    Ok(())
}

unsafe extern "win64" fn add_ref(this: Object) -> u32 {
    let mut map = objects();
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return 0;
    };
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

unsafe extern "win64" fn release(this: Object) -> u32 {
    let mut map = objects();
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return 0;
    };
    entry.refs -= 1;
    if entry.refs != 0 {
        return entry.refs;
    }
    let old = map.remove(&(this as usize));
    drop(map);
    drop(old);
    0
}

unsafe extern "win64" fn query(this: Object, iid: *const Guid, out: *mut Object) -> HRESULT {
    if check(out, 1, true).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if check(iid, 1, false).is_err() {
        return E_POINTER;
    }
    if ![IID_MESH, IID_BASE, IID_IUnknown].contains(&iid.read_unaligned()) {
        return E_NOINTERFACE;
    }
    if add_ref(this) == 0 {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(this);
    S_OK
}

unsafe extern "win64" fn faces(this: Object) -> u32 {
    object(this).map_or(0, |m| m.faces)
}

unsafe extern "win64" fn vertices(this: Object) -> u32 {
    object(this).map_or(0, |m| m.data().buffers.vertices)
}

unsafe extern "win64" fn fvf(this: Object) -> u32 {
    object(this).map_or(0, |m| m.fvf)
}

unsafe extern "win64" fn stride(this: Object) -> u32 {
    object(this).map_or(0, |m| m.data().buffers.layout.stride as u32)
}

unsafe extern "win64" fn options(this: Object) -> u32 {
    object(this).map_or(0, |m| m.options)
}

unsafe extern "win64" fn get_declaration(this: Object, out: *mut Element) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let layout = mesh.data().buffers.layout;
        write_array(out, &layout.elements[..=layout.count])
    })
}

unsafe extern "win64" fn get_device(this: Object, out: *mut Object) -> HRESULT {
    run(|| object(this)?.device.give(out))
}

unsafe extern "win64" fn get_vertex(this: Object, out: *mut Object) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let vertex = mesh.data().buffers.vertex.clone();
        vertex.give(out)
    })
}

unsafe extern "win64" fn get_index(this: Object, out: *mut Object) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let index = mesh.data().buffers.index.clone();
        index.give(out)
    })
}

unsafe extern "win64" fn lock_vertex(this: Object, flags: u32, out: *mut Object) -> HRESULT {
    run(|| object(this)?.lock_buffer(false, flags, out))
}

unsafe extern "win64" fn unlock_vertex(this: Object) -> HRESULT {
    run(|| object(this)?.unlock_buffer(false))
}

unsafe extern "win64" fn lock_index(this: Object, flags: u32, out: *mut Object) -> HRESULT {
    run(|| object(this)?.lock_buffer(true, flags, out))
}

unsafe extern "win64" fn unlock_index(this: Object) -> HRESULT {
    run(|| object(this)?.unlock_buffer(true))
}

unsafe extern "win64" fn lock_attributes(this: Object, flags: u32, out: *mut *mut u32) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        let mesh = object(this)?;
        let mut state = mesh.data();
        if state.changing {
            return Err(D3DERR_INVALIDCALL);
        }
        state.locks[2] = state.locks[2].checked_add(1).ok_or(D3DERR_INVALIDCALL)?;
        if flags & READONLY == 0 {
            state.table.clear();
        }
        out.write_unaligned(state.attributes.as_mut_ptr());
        Ok(())
    })
}

unsafe extern "win64" fn unlock_attributes(this: Object) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let mut state = mesh.data();
        state.locks[2] = state.locks[2].checked_sub(1).ok_or(D3DERR_INVALIDCALL)?;
        Ok(())
    })
}

unsafe extern "win64" fn get_table(this: Object, table: *mut Range, count: *mut u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let state = mesh.data();
        check(count, 1, true)?;
        let needed = state.table.len() as u32;
        if !table.is_null() {
            check(count, 1, false)?;
            if count.read_unaligned() < needed {
                // The table may have grown since the caller queried its size.
                count.write_unaligned(needed);
                return Err(D3DERR_INVALIDCALL);
            }
            write_array(table, &state.table)?;
        }
        count.write_unaligned(needed);
        Ok(())
    })
}

unsafe extern "win64" fn set_table(this: Object, table: *const Range, count: u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        if (count == 0) != table.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let ranges = read_array(table, count as usize)?;
        let mut state = mesh.data();
        if state.changing {
            return Err(D3DERR_INVALIDCALL);
        }
        state.table = ranges;
        Ok(())
    })
}

// Match D3DX's state calls even if a valid subset has no faces. Draw only
// consecutive runs belonging to that attribute and propagate device errors.
unsafe extern "win64" fn draw_subset(this: Object, id: u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let (buffers, attributes) = {
            let state = mesh.data();
            if state.changing || state.locks != [0; 3] {
                return Err(D3DERR_INVALIDCALL);
            }
            (state.buffers.clone(), copy(&state.attributes)?)
        };
        let declaration = buffers.declaration.as_ref().ok_or(E_FAIL)?;
        declaration.verify()?;
        buffers.vertex.verify()?;
        buffers.index.verify()?;
        let device = &mesh.device;
        device.request(87, [declaration.address as u64])?;
        device.request(
            100,
            [
                0,
                buffers.vertex.address as u64,
                0,
                buffers.layout.stride as u64,
            ],
        )?;
        device.request(104, [buffers.index.address as u64])?;
        let mut offset = 0usize;
        for run in attributes.chunk_by(|a, b| a == b) {
            if run[0] == id {
                device.request(
                    82,
                    [
                        4,
                        0,
                        0,
                        buffers.vertices as u64,
                        (offset * 3) as u64,
                        run.len() as u64,
                    ],
                )?;
            }
            offset += run.len();
        }
        Ok(())
    })
}

unsafe extern "win64" fn update_semantics(this: Object, decl: *const Element) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let layout = Layout::read(decl)?;
        let current = mesh.snapshot()?;
        if current.layout.stride != layout.stride {
            return Err(D3DERR_INVALIDCALL);
        }
        // The API stores a valid-sized declaration even when the device
        // rejects its semantics. DrawSubset must then fail, not reuse stale
        // hardware state. A stale device or missing method is a hard error.
        mesh.device.verify()?;
        checked_method(mesh.device.ptr(), 86)?;
        let next = match mesh.device.declaration(&layout) {
            Ok(v) => Some(Arc::new(v)),
            Err(D3DERR_INVALIDCALL) => None,
            Err(e) => return Err(e),
        };
        let old = {
            let mut data = mesh.data();
            if data.changing {
                return Err(D3DERR_INVALIDCALL);
            }
            data.buffers.layout = layout;
            std::mem::replace(&mut data.buffers.declaration, next)
        };
        drop(old);
        Ok(())
    })
}

fn identity(count: u32) -> Hr<Vec<u32>> {
    let mut order = reserve(count as usize)?;
    order.extend(0..count);
    Ok(order)
}

unsafe extern "win64" fn from_reps(this: Object, points: *const u32, out: *mut u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let buffers = mesh.snapshot()?;
        check(out, mesh.faces as usize * 3, true)?;
        let points = if points.is_null() {
            identity(buffers.vertices)?
        } else {
            read_array(points, buffers.vertices as usize)?
        };
        let indices = buffers.triangles(mesh.faces, mesh.options)?;
        let result = adjacency::from_representatives(&points, &indices)?;
        write_array(out, &result)
    })
}

fn root(points: &mut [u32], mut v: u32) -> u32 {
    while points[v as usize] != v {
        let parent = points[v as usize];
        points[v as usize] = points[parent as usize];
        v = parent;
    }
    v
}

pub(in crate::misc) fn point_reps(indices: &[[u32; 3]], neighbors: &[[u32; 3]], vertices: u32) -> Hr<Vec<u32>> {
    let mut points = identity(vertices)?;
    for (face, adj) in neighbors.iter().enumerate() {
        for (edge, &other) in adj.iter().enumerate() {
            if other == UNUSED {
                continue;
            }
            let pair = neighbors.get(other as usize).ok_or(D3DERR_INVALIDCALL)?;
            let back = pair
                .iter()
                .position(|&v| v == face as u32)
                .ok_or(D3DERR_INVALIDCALL)?;
            if face == other as usize {
                return Err(D3DERR_INVALIDCALL);
            }
            // Edge i is directed vertex i -> vertex (i+1)%3. Its mate runs
            // the other way. Use the lowest numbered equivalent vertex.
            for d in 0..2 {
                let a = root(&mut points, indices[face][(edge + d) % 3]);
                let b = root(&mut points, indices[other as usize][(back + 1 - d) % 3]);
                points[a.max(b) as usize] = a.min(b);
            }
        }
    }
    for i in 0..vertices {
        points[i as usize] = root(&mut points, i);
    }
    Ok(points)
}

unsafe extern "win64" fn to_reps(this: Object, neighbors: *const u32, out: *mut u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let buffers = mesh.snapshot()?;
        check(out, buffers.vertices as usize, true)?;
        let neighbors = read_array(neighbors.cast::<[u32; 3]>(), mesh.faces as usize)?;
        let indices = buffers.triangles(mesh.faces, mesh.options)?;
        write_array(out, &point_reps(&indices, &neighbors, buffers.vertices)?)
    })
}

pub(super) unsafe extern "win64" fn generate_adjacency(this: Object, epsilon: f32, out: *mut u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let buffers = mesh.snapshot()?;
        check(out, mesh.faces as usize * 3, true)?;
        let positions = buffers.positions()?;
        let indices = buffers.triangles(mesh.faces, mesh.options)?;
        let result = adjacency::adjacency(&positions, &indices, epsilon)?;
        write_array(out, &result)
    })
}
crate::win64_bridge!(fn generate_adjacency(Object,f32,*mut u32)->HRESULT);

// Components absent from the destination are dropped. New attributes are
// initialized to zero, and scalar/vector expansion supplies (0,0,0,1).
pub(super) fn unpack(ty: u8, src: &[u8]) -> Hr<[f32; 4]> {
    let mut values = [0., 0., 0., 1.];
    match ty {
        0..=3 => {
            for (x, b) in values.iter_mut().zip(src.chunks_exact(4)) {
                *x = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
        }
        4 => values = [src[2], src[1], src[0], src[3]].map(|x| x as f32 / 255.),
        5 | 8 => {
            for (x, &v) in values.iter_mut().zip(src) {
                *x = v as f32 / if ty == 5 { 1. } else { 255. };
            }
        }
        6 | 7 | 9..=12 | 15 | 16 => {
            for (x, b) in values.iter_mut().zip(src.chunks_exact(2)) {
                let v = u16::from_le_bytes([b[0], b[1]]);
                *x = match ty {
                    6 | 7 => v as i16 as f32,
                    9 | 10 => (v as i16 as f32 / 32767.).max(-1.),
                    11 | 12 => v as f32 / 65535.,
                    _ => math::float_16_to_32(v),
                };
            }
        }
        13 | 14 => {
            let bits = u32::from_le_bytes([src[0], src[1], src[2], src[3]]);
            for (i, x) in values[..3].iter_mut().enumerate() {
                let n = ((bits >> (10 * i)) & 1023) as i32;
                *x = if ty == 13 {
                    n as f32
                } else {
                    (((n << 22) >> 22) as f32 / 511.).max(-1.)
                };
            }
        }
        _ => return Err(D3DERR_INVALIDCALL),
    }
    Ok(values)
}

pub(super) fn pack(ty: u8, v: [f32; 4], dst: &mut [u8]) -> Hr {
    match ty {
        0..=3 => {
            for (x, b) in v.into_iter().zip(dst.chunks_exact_mut(4)) {
                b.copy_from_slice(&x.to_le_bytes());
            }
        }
        4 | 5 | 8 => {
            for (i, b) in dst.iter_mut().enumerate() {
                let x = if ty == 4 { v[[2, 1, 0, 3][i]] } else { v[i] };
                *b = if ty == 5 {
                    x.round() as u8
                } else {
                    (x * 255.).round() as u8
                };
            }
        }
        6 | 7 | 9..=12 | 15 | 16 => {
            for (x, b) in v.into_iter().zip(dst.chunks_exact_mut(2)) {
                let bits = match ty {
                    6 | 7 => x.round() as i16 as u16,
                    9 | 10 => (x.clamp(-1., 1.) * 32767.).round() as i16 as u16,
                    11 | 12 => (x * 65535.).round() as u16,
                    _ => math::float_32_to_16(x),
                };
                b.copy_from_slice(&bits.to_le_bytes());
            }
        }
        13 | 14 => {
            let mut bits = 0;
            for (i, &x) in v[..3].iter().enumerate() {
                let n = if ty == 13 {
                    x.clamp(0., 1023.).round() as u32
                } else {
                    (x.clamp(-1., 1.) * 511.).round() as i32 as u32
                };
                bits |= (n & 1023) << (i * 10);
            }
            dst.copy_from_slice(&bits.to_le_bytes());
        }
        _ => return Err(D3DERR_INVALIDCALL),
    }
    Ok(())
}

pub(super) fn convert_vertices(src: Vec<u8>, count: u32, before: &Layout, after: &Layout) -> Hr<Vec<u8>> {
    if before.attributes() == after.attributes() {
        return Ok(src);
    }
    let size = extent(count, after.stride)?;
    let mut out = reserve(size)?;
    out.resize(size, 0);
    for origin in before.attributes() {
        let Some(target) = after
            .attributes()
            .iter()
            .find(|e| e.usage == origin.usage && e.usage_index == origin.usage_index)
        else {
            continue;
        };
        let a = TYPE_SIZE[origin.elem_type as usize] as usize;
        let b = TYPE_SIZE[target.elem_type as usize] as usize;
        for i in 0..count as usize {
            let from = i * before.stride + origin.offset as usize;
            let to = i * after.stride + target.offset as usize;
            let input = &src[from..from + a];
            let output = &mut out[to..to + b];
            if origin.elem_type == target.elem_type {
                output.copy_from_slice(input);
            } else {
                pack(target.elem_type, unpack(origin.elem_type, input)?, output)?;
            }
        }
    }
    Ok(out)
}

pub(in crate::misc) fn index_bytes(indices: &[[u32; 3]], options: u32) -> Hr<Vec<u8>> {
    let mut raw = reserve(extent(indices.len() as u32, triangle_size(options))?)?;
    for &v in indices.iter().flatten() {
        if options & INDEX32 != 0 {
            raw.extend_from_slice(&v.to_le_bytes());
        } else {
            let value = u16::try_from(v).map_err(|_| D3DERR_INVALIDCALL)?;
            raw.extend_from_slice(&value.to_le_bytes());
        }
    }
    Ok(raw)
}

impl Mesh {
    unsafe fn duplicate(&self, options: u32, layout: Layout, device: Object) -> Hr<Self> {
        let (old, attributes, table) = {
            let state = self.data();
            if state.changing || state.locks != [0; 3] {
                return Err(D3DERR_INVALIDCALL);
            }
            (
                state.buffers.clone(),
                copy(&state.attributes)?,
                copy(&state.table)?,
            )
        };
        let shared = if options & SHARE != 0 {
            if old.layout.attributes() != layout.attributes() || device != self.device.ptr() {
                return Err(D3DERR_INVALIDCALL);
            }
            Some(Arc::new(Interface::retain(old.vertex.ptr())?))
        } else {
            None
        };
        let next = Self::create(
            self.faces,
            old.vertices,
            options & !SHARE,
            layout,
            device,
            shared,
        )?;
        let target = next.snapshot()?;
        if options & SHARE == 0 {
            let source = old
                .vertex
                .read_bytes(extent(old.vertices, old.layout.stride)?)?;
            let bytes = convert_vertices(source, old.vertices, &old.layout, &layout)?;
            target.vertex.fill(&bytes)?;
        }
        let input = old
            .index
            .read_bytes(extent(self.faces, triangle_size(self.options))?)?;
        if (options ^ self.options) & INDEX32 == 0 {
            target.index.fill(&input)?;
        } else {
            let mut result = reserve(extent(self.faces, triangle_size(options))?)?;
            if options & INDEX32 == 0 {
                for chunk in input.chunks_exact(4) {
                    let v = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    result.extend_from_slice(&(v as u16).to_le_bytes());
                }
            } else {
                for chunk in input.chunks_exact(2) {
                    let v = u16::from_le_bytes([chunk[0], chunk[1]]);
                    result.extend_from_slice(&(v as u32).to_le_bytes());
                }
            }
            target.index.fill(&result)?;
        }
        {
            let mut data = next.data();
            data.attributes = attributes;
            data.table = table;
        }
        Ok(next)
    }
}

unsafe extern "win64" fn clone_mesh(
    this: Object,
    options: u32,
    decl: *const Element,
    device: Object,
    out: *mut Object,
) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        let mesh = object(this)?;
        publish(mesh.duplicate(options, Layout::read(decl)?, device)?, out)
    })
}

unsafe extern "win64" fn clone_fvf(
    this: Object,
    options: u32,
    fvf: u32,
    device: Object,
    out: *mut Object,
) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        let mesh = object(this)?;
        publish(
            mesh.duplicate(options, Layout::from_fvf(fvf)?, device)?,
            out,
        )
    })
}

const DEVICE_INDEPENDENT: u32 = 0x0040_0000;
const COMPACT: u32 = 0x0100_0000;
const ATTR_SORT: u32 = 0x0200_0000;
const VERTEX_CACHE: u32 = 0x0400_0000;
const STRIP_ORDER: u32 = 0x0800_0000;
const IGNORE_VERTICES: u32 = 0x1000_0000;
const DO_NOT_SPLIT: u32 = 0x2000_0000;
const REORDER: u32 = VERTEX_CACHE | STRIP_ORDER;
const OPT_FLAGS: u32 =
    DEVICE_INDEPENDENT | COMPACT | ATTR_SORT | REORDER | IGNORE_VERTICES | DO_NOT_SPLIT;

struct Outputs {
    adjacency: *mut u32,
    faces: *mut u32,
    vertices: *mut Object,
}

impl Outputs {
    fn check(&self, faces: usize) -> Hr {
        if !self.adjacency.is_null() {
            check(self.adjacency, faces * 3, true)?;
        }
        if !self.faces.is_null() {
            check(self.faces, faces, true)?;
        }
        if !self.vertices.is_null() {
            check(self.vertices, 1, true)?;
        }
        Ok(())
    }
}

pub(in crate::misc) fn ranges(triangles: &[[u32; 3]], attributes: &[u32]) -> Hr<Vec<Range>> {
    let mut result = reserve(attributes.chunk_by(|a, b| a == b).count())?;
    let mut first = 0usize;
    for run in attributes.chunk_by(|a, b| a == b) {
        let mut low = UNUSED;
        let mut high = 0;
        let end = first + run.len();
        for &i in triangles[first..end].iter().flatten() {
            low = low.min(i);
            high = high.max(i);
        }
        result.push(Range {
            id: run[0],
            first_face: first as u32,
            faces: run.len() as u32,
            first_vertex: low,
            vertices: high - low + 1,
        });
        first = end;
    }
    Ok(result)
}

// The output face remap runs new -> old. Work in that order until
// remapping the adjacency values, where the inverse permutation is needed.
pub(in crate::misc) fn face_permutation(
    flags: u32,
    indices: &[[u32; 3]],
    vertices: u32,
    attrs: &[u32],
    neighbors: &[[u32; 3]],
) -> Hr<Vec<u32>> {
    let mut order = identity(indices.len() as u32)?;
    if flags & ATTR_SORT != 0 {
        order.sort_unstable_by_key(|&i| (attrs[i as usize], i));
    }
    if flags & REORDER == 0 {
        return Ok(order);
    }
    let mut remaining = reserve(indices.len())?;
    remaining.resize(indices.len(), false);
    for subset in order.chunk_by_mut(|a, b| attrs[*a as usize] == attrs[*b as usize]) {
        let old = copy(subset)?;
        if flags & VERTEX_CACHE != 0 {
            let mut local = reserve(old.len())?;
            local.extend(old.iter().map(|&i| indices[i as usize]));
            let permutation = mesh_cpu::face_order(&local, vertices)?;
            for (slot, source) in subset.iter_mut().zip(permutation) {
                *slot = old[source as usize];
            }
        } else {
            // Build strips by walking unvisited edges of each attribute
            // subset. Prefer continuations with fewer unused neighbors.
            for &i in &old {
                remaining[i as usize] = true;
            }
            let mut at = 0;
            for &start in &old {
                let mut current = Some(start);
                while let Some(i) = current.filter(|&i| remaining[i as usize]) {
                    remaining[i as usize] = false;
                    subset[at] = i;
                    at += 1;
                    current = neighbors[i as usize]
                        .iter()
                        .copied()
                        .filter(|&v| v != UNUSED && remaining[v as usize])
                        .min_by_key(|&v| {
                            neighbors[v as usize]
                                .iter()
                                .filter(|&&n| n != UNUSED && remaining[n as usize])
                                .count()
                        });
                }
            }
        }
    }
    Ok(order)
}

pub(in crate::misc) fn vertex_permutation(
    flags: u32,
    faces: &mut [[u32; 3]],
    count: u32,
    attrs: &[u32],
) -> Hr<Vec<u32>> {
    if flags & IGNORE_VERTICES != 0 {
        return identity(count);
    }
    let mut order = reserve(count as usize)?;
    if flags & (REORDER | ATTR_SORT) == 0 {
        // Keep the old order among retained vertices on a plain compact.
        let mut inverse = identity(count)?;
        inverse.fill(UNUSED);
        for &idx in faces.iter().flatten() {
            inverse[idx as usize] = 0;
        }
        for (i, next) in inverse.iter_mut().enumerate() {
            if *next != UNUSED {
                *next = order.len() as u32;
                order.push(i as u32);
            }
        }
        for v in faces.iter_mut().flatten() {
            *v = inverse[*v as usize];
        }
    } else {
        let split = flags & (ATTR_SORT | DO_NOT_SPLIT) == ATTR_SORT;
        let mut inverse = HashMap::new();
        inverse
            .try_reserve((count as usize).min(faces.len() * 3))
            .map_err(|_| E_OUTOFMEMORY)?;
        for (tri, &attr) in faces.iter_mut().zip(attrs) {
            for vertex in tri {
                let key = (*vertex, if split { attr } else { 0 });
                if let Some(&id) = inverse.get(&key) {
                    *vertex = id;
                } else {
                    if order.len() >= MAX_BUFFER / size_of::<u32>() {
                        return Err(E_OUTOFMEMORY);
                    }
                    order.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                    inverse.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                    let next = order.len() as u32;
                    inverse.insert(key, next);
                    order.push(*vertex);
                    *vertex = next;
                }
            }
        }
    }
    Ok(order)
}

struct Change<'a>(&'a Mesh);
impl Drop for Change<'_> {
    fn drop(&mut self) {
        self.0.data().changing = false;
    }
}

impl Mesh {
    unsafe fn optimize(&self, flags: u32, input: *const u32, outputs: Outputs) -> Hr {
        if flags & !OPT_FLAGS != 0
            || flags & (COMPACT | ATTR_SORT | REORDER) == 0
            || flags & REORDER == REORDER
            || (input.is_null() && (flags & REORDER != 0 || !outputs.adjacency.is_null()))
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let n = self.faces as usize;
        outputs.check(n)?;
        let neighbors = if input.is_null() {
            Vec::new()
        } else {
            let values = read_array(input.cast::<[u32; 3]>(), n)?;
            if values
                .iter()
                .flatten()
                .any(|&v| v != UNUSED && v >= self.faces)
            {
                return Err(D3DERR_INVALIDCALL);
            }
            values
        };
        let (old, attributes) = {
            let mut state = self.data();
            if state.changing || state.locks != [0; 3] {
                return Err(D3DERR_INVALIDCALL);
            }
            let attrs = copy(&state.attributes)?;
            state.changing = true;
            (state.buffers.clone(), attrs)
        };
        let _change = Change(self);
        let indices = old.triangles(self.faces, self.options)?;
        let order = face_permutation(flags, &indices, old.vertices, &attributes, &neighbors)?;
        let mut triangles = reserve(n)?;
        let mut attrs = reserve(n)?;
        for &i in &order {
            triangles.push(indices[i as usize]);
            attrs.push(attributes[i as usize]);
        }
        let mut vertices = vertex_permutation(flags, &mut triangles, old.vertices, &attrs)?;
        let count = vertices.len() as u32;
        let table = if flags & ATTR_SORT != 0 {
            ranges(&triangles, &attrs)?
        } else {
            Vec::new()
        };
        let mut adjacency = reserve(if outputs.adjacency.is_null() { 0 } else { n })?;
        if !outputs.adjacency.is_null() {
            let mut inverse = identity(self.faces)?;
            for (i, &face) in order.iter().enumerate() {
                inverse[face as usize] = i as u32;
            }
            for &face in &order {
                adjacency.push(neighbors[face as usize].map(|v| {
                    if v == UNUSED {
                        v
                    } else {
                        inverse[v as usize]
                    }
                }));
            }
        }
        // Keep original storage untouched until all device calls succeed.
        let bytes = index_bytes(&triangles, self.options)?;
        let index = Arc::new(
            self.device
                .create_buffer(true, bytes.len(), self.options, 0)?,
        );
        index.fill(&bytes)?;
        let vertex = if flags & IGNORE_VERTICES != 0 {
            old.vertex.clone()
        } else {
            let stride = old.layout.stride;
            let bytes = old.vertex.read_bytes(extent(old.vertices, stride)?)?;
            let size = extent(count, stride)?;
            let result = self
                .device
                .create_buffer(false, size, self.options, self.fvf)?;
            result.locked(size, 0, |out| {
                for (i, &v) in vertices.iter().enumerate() {
                    std::ptr::copy(
                        bytes.as_ptr().add(v as usize * stride),
                        out.add(i * stride),
                        stride,
                    );
                }
                Ok(())
            })?;
            Arc::new(result)
        };
        let mut remap = Vec::new();
        if !outputs.vertices.is_null() {
            if vertices.len() < old.vertices as usize {
                vertices.resize(old.vertices as usize, UNUSED);
            }
            remap = reserve(vertices.len() * 4)?;
            for v in vertices {
                remap.extend_from_slice(&v.to_le_bytes());
            }
        }
        outputs.check(n)?;
        {
            let mut state = self.data();
            state.buffers.index = index;
            state.buffers.vertex = vertex;
            state.buffers.vertices = count;
            state.attributes = attrs;
            state.table = table;
        }
        if !outputs.adjacency.is_null() {
            write_array(outputs.adjacency.cast::<[u32; 3]>(), &adjacency)?;
        }
        if !outputs.faces.is_null() {
            write_array(outputs.faces, &order)?;
        }
        if !outputs.vertices.is_null() {
            outputs.vertices.write_unaligned(super::blob::new(remap));
        }
        Ok(())
    }
}

unsafe extern "win64" fn optimize(
    this: Object,
    flags: u32,
    input: *const u32,
    out: *mut u32,
    faces: *mut u32,
    vertices: *mut Object,
    mesh_out: *mut Object,
) -> HRESULT {
    run(|| {
        check(mesh_out, 1, true)?;
        let mesh = object(this)?;
        let layout = mesh.snapshot()?.layout;
        let clone = mesh.duplicate(mesh.options, layout, mesh.device.ptr())?;
        clone.optimize(
            flags,
            input,
            Outputs {
                adjacency: out,
                faces,
                vertices,
            },
        )?;
        publish(clone, mesh_out)
    })
}

unsafe extern "win64" fn optimize_in_place(
    this: Object,
    flags: u32,
    input: *const u32,
    out: *mut u32,
    faces: *mut u32,
    vertices: *mut Object,
) -> HRESULT {
    run(|| {
        object(this)?.optimize(
            flags,
            input,
            Outputs {
                adjacency: out,
                faces,
                vertices,
            },
        )
    })
}

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 29]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID_BASE, "ID3DXBaseMesh");
        name_iid(IID_MESH, "ID3DXMesh");
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            draw_subset as *const () as usize,
            faces as *const () as usize,
            vertices as *const () as usize,
            fvf as *const () as usize,
            get_declaration as *const () as usize,
            stride as *const () as usize,
            options as *const () as usize,
            get_device as *const () as usize,
            clone_fvf as *const () as usize,
            clone_mesh as *const () as usize,
            get_vertex as *const () as usize,
            get_index as *const () as usize,
            lock_vertex as *const () as usize,
            unlock_vertex as *const () as usize,
            lock_index as *const () as usize,
            unlock_index as *const () as usize,
            get_table as *const () as usize,
            from_reps as *const () as usize,
            to_reps as *const () as usize,
            crate::bridge_entry!(generate_adjacency) as usize,
            update_semantics as *const () as usize,
            lock_attributes as *const () as usize,
            unlock_attributes as *const () as usize,
            optimize as *const () as usize,
            optimize_in_place as *const () as usize,
            set_table as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn D3DXCreateMesh(
    faces: u32,
    vertices: u32,
    options: u32,
    decl: *const Element,
    device: Object,
    out: *mut Object,
) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        publish(
            Mesh::create(faces, vertices, options, Layout::read(decl)?, device, None)?,
            out,
        )
    })
}

pub unsafe extern "win64" fn D3DXCreateMeshFVF(
    faces: u32,
    vertices: u32,
    options: u32,
    fvf: u32,
    device: Object,
    out: *mut Object,
) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        publish(
            Mesh::create(
                faces,
                vertices,
                options,
                Layout::from_fvf(fvf)?,
                device,
                None,
            )?,
            out,
        )
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::cell::Cell;
    use std::ptr::null;

    #[repr(C)]
    pub(in super::super) struct TestDevice {
        table: *const usize,
        refs: Cell<u32>,
        pub(in super::super) live: Cell<u32>,
        pub(in super::super) fail: Cell<usize>,
        draw: Cell<(u32, u32, u32)>,
        calls: Cell<u32>,
        vertex: Cell<[u32; 4]>,
        pub(in super::super) index: Cell<[u32; 4]>,
    }

    #[repr(C)]
    struct Buffer {
        table: *const usize,
        owner: *mut TestDevice,
        refs: u32,
        locks: u32,
        bytes: Vec<u8>,
    }

    unsafe extern "win64" fn retain_device(this: *mut TestDevice) -> u32 {
        let refs = &(*this).refs;
        refs.set(refs.get() + 1);
        refs.get()
    }

    unsafe extern "win64" fn release_device(this: *mut TestDevice) -> u32 {
        let refs = &(*this).refs;
        refs.set(refs.get() - 1);
        refs.get()
    }

    unsafe extern "win64" fn retain_buffer(this: *mut Buffer) -> u32 {
        (*this).refs += 1;
        (*this).refs
    }

    unsafe extern "win64" fn release_buffer(this: *mut Buffer) -> u32 {
        (*this).refs -= 1;
        let refs = (*this).refs;
        if refs == 0 {
            let live = &(*(*this).owner).live;
            live.set(live.get() - 1);
            drop(Box::from_raw(this));
        }
        refs
    }

    unsafe extern "win64" fn lock(
        this: *mut Buffer,
        offset: u32,
        size: u32,
        out: *mut *mut u8,
        _flags: u32,
    ) -> HRESULT {
        if offset != 0 || size != 0 || out.is_null() {
            return D3DERR_INVALIDCALL;
        }
        let fail = (*(*this).owner).fail.get();
        if fail == 11 {
            return E_FAIL;
        }
        (*this).locks += 1;
        let p = if fail == 111 {
            null_mut()
        } else {
            (*this).bytes.as_mut_ptr().add(1)
        };
        out.write_unaligned(p);
        S_OK
    }

    unsafe extern "win64" fn unlock(this: *mut Buffer) -> HRESULT {
        if (*this).locks == 0 {
            return D3DERR_INVALIDCALL;
        }
        (*this).locks -= 1;
        if (*(*this).owner).fail.get() == 12 {
            E_FAIL
        } else {
            S_OK
        }
    }

    unsafe fn make(device: *mut TestDevice, size: u32, out: *mut Object) -> HRESULT {
        static TABLE: OnceLock<[usize; 14]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            let mut table = [0; 14];
            table[1] = retain_buffer as *const () as usize;
            table[2] = release_buffer as *const () as usize;
            table[11] = lock as *const () as usize;
            table[12] = unlock as *const () as usize;
            table
        });
        if out.is_null() || size > 1024 * 1024 {
            return E_FAIL;
        }
        let b = Box::new(Buffer {
            table,
            owner: device,
            refs: 1,
            locks: 0,
            bytes: vec![0; size as usize + 2],
        });
        (*device).live.set((*device).live.get() + 1);
        out.write_unaligned(Box::into_raw(b).cast());
        S_OK
    }

    unsafe extern "win64" fn create_buffer<const SLOT: usize>(
        device: *mut TestDevice,
        size: u32,
        usage: u32,
        format: u32,
        pool: u32,
        out: *mut Object,
        shared: Object,
    ) -> HRESULT {
        if !shared.is_null() || size == 0 {
            return D3DERR_INVALIDCALL;
        }
        if (*device).fail.get() == SLOT {
            return E_FAIL;
        }
        let desc = [size, usage, format, pool];
        if SLOT == 26 {
            (*device).vertex.set(desc);
        } else {
            (*device).index.set(desc);
        }
        make(device, size, out)
    }

    unsafe extern "win64" fn create_declaration(
        device: *mut TestDevice,
        decl: *const Element,
        out: *mut Object,
    ) -> HRESULT {
        if (*device).fail.get() == 86 {
            return E_FAIL;
        }
        if (*device).fail.get() == 186 {
            return D3DERR_INVALIDCALL;
        }
        if decl.is_null() {
            return D3DERR_INVALIDCALL;
        }
        make(device, 0, out)
    }

    unsafe extern "win64" fn bind<const SLOT: usize>(
        device: *mut TestDevice,
        data: Object,
    ) -> HRESULT {
        if data.is_null() {
            return D3DERR_INVALIDCALL;
        }
        if (*device).fail.get() == SLOT {
            E_FAIL
        } else {
            S_OK
        }
    }

    unsafe extern "win64" fn stream(
        device: *mut TestDevice,
        index: u32,
        data: Object,
        offset: u32,
        size: u32,
    ) -> HRESULT {
        if index != 0 || offset != 0 || size == 0 {
            return D3DERR_INVALIDCALL;
        }
        bind::<100>(device, data)
    }

    unsafe extern "win64" fn draw(
        device: *mut TestDevice,
        kind: u32,
        base: i32,
        min: u32,
        num: u32,
        start: u32,
        count: u32,
    ) -> HRESULT {
        if (kind, base, min) != (4, 0, 0) {
            return D3DERR_INVALIDCALL;
        }
        (*device).calls.set((*device).calls.get() + 1);
        (*device).draw.set((num, start, count));
        if (*device).fail.get() == 82 {
            E_FAIL
        } else {
            S_OK
        }
    }

    impl TestDevice {
        pub(in super::super) fn new() -> Box<Self> {
            static TABLE: OnceLock<[usize; 105]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                let mut table = [0; 105];
                table[1] = retain_device as *const () as usize;
                table[2] = release_device as *const () as usize;
                table[26] = create_buffer::<26> as *const () as usize;
                table[27] = create_buffer::<27> as *const () as usize;
                table[82] = draw as *const () as usize;
                table[86] = create_declaration as *const () as usize;
                table[87] = bind::<87> as *const () as usize;
                table[100] = stream as *const () as usize;
                table[104] = bind::<104> as *const () as usize;
                table
            });
            Box::new(Self {
                table,
                refs: Cell::new(1),
                live: Cell::new(0),
                fail: Cell::new(0),
                draw: Cell::new((0, 0, 0)),
                calls: Cell::new(0),
                vertex: Cell::new([0; 4]),
                index: Cell::new([0; 4]),
            })
        }
        pub(in super::super) fn ptr(&mut self) -> Object {
            (self as *mut Self).cast()
        }
        pub(in super::super) fn refs(&self) -> u32 {
            self.refs.get()
        }
    }

    #[test]
    fn typed_mesh_factories() {
        type Fvf = unsafe extern "win64" fn(u32, u32, u32, u32, Object, *mut Object) -> HRESULT;
        type Decl =
            unsafe extern "win64" fn(u32, u32, u32, *const Element, Object, *mut Object) -> HRESULT;
        unsafe {
            let mut device = TestDevice::new();
            for version in [24, 36, 43] {
                let dll = format!("d3dx9_{version}.dll");
                let f: Fvf = std::mem::transmute(crate::lookup(&dll, "D3DXCreateMeshFVF").unwrap());
                let d: Decl = std::mem::transmute(crate::lookup(&dll, "D3DXCreateMesh").unwrap());
                let mut mesh = null_mut();
                assert_eq!(f(1, 3, 0x220, 2, device.ptr(), &mut mesh), S_OK);
                let mut decl = [Element::default(); 65];
                assert_eq!(get_declaration(mesh, decl.as_mut_ptr()), S_OK);
                assert_eq!(release(mesh), 0);
                assert_eq!(d(1, 3, 0x221, decl.as_ptr(), device.ptr(), &mut mesh), S_OK);
                assert_eq!(stride(mesh), 12);
                assert_eq!(release(mesh), 0);
            }
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    #[test]
    fn factory_unwinds_failures_and_rejects_dead_objects() {
        unsafe {
            let mut device = TestDevice::new();
            let invalid = 0x123usize as Object;
            let mut out = invalid;
            assert_eq!(
                D3DXCreateMeshFVF(1, 3, 0, 2, invalid, &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXCreateMeshFVF(1, 3, SHARE, 2, device.ptr(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXCreateMeshFVF(u32::MAX, 3, 0, 2, device.ptr(), &mut out),
                E_OUTOFMEMORY
            );
            assert_eq!(
                D3DXCreateMesh(1, 3, 0, null(), device.ptr(), &mut out),
                D3DERR_INVALIDCALL
            );
            for slot in [86, 26, 27] {
                device.fail.set(slot);
                assert_eq!(
                    D3DXCreateMeshFVF(1, 3, 0, 2, device.ptr(), &mut out),
                    E_FAIL
                );
                assert_eq!(out, invalid);
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
            device.fail.set(0);
            let mut space = [0x55u8; 10];
            let p = space.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(
                D3DXCreateMeshFVF(1, 3, 0x221 | 0x40 | 0x800 | 0x8000, 0x12, device.ptr(), p),
                S_OK
            );
            out = p.read_unaligned();
            assert_eq!((space[0], space[9]), (0x55, 0x55));
            assert_eq!(device.index.get(), [12, 0x200, 102, 1]);
            assert_eq!(device.vertex.get(), [72, 0x18, 0x12, 1]);
            let mut base = null_mut();
            assert_eq!(query(out, &IID_BASE, &mut base), S_OK);
            assert_eq!(base, out);
            assert_eq!(release(base), 1);
            assert_eq!(get_device(out, &mut base), S_OK);
            assert_eq!(base, device.ptr());
            assert_eq!(release_device(base.cast()), 2);
            assert_eq!(release(out), 0);
            assert_eq!(add_ref(out), 0);
            assert_eq!(get_device(out, &mut base), D3DERR_INVALIDCALL);
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    unsafe fn populated(device: &mut TestDevice) -> Object {
        let mut mesh = null_mut();
        assert_eq!(
            D3DXCreateMeshFVF(2, 5, 0x220, 2, device.ptr(), &mut mesh),
            S_OK
        );
        let mut data = null_mut();
        assert_eq!(lock_vertex(mesh, 0, &mut data), S_OK);
        data.cast::<[[f32; 3]; 5]>().write_unaligned([
            [0., 0., 1.],
            [1., 0., 1.],
            [0., 1., 1.],
            [1., 1., 1.],
            [8., 8., 8.],
        ]);
        assert_eq!(unlock_vertex(mesh), S_OK);
        assert_eq!(lock_index(mesh, 0, &mut data), S_OK);
        data.cast::<[u16; 6]>().write_unaligned([0, 1, 2, 2, 1, 3]);
        assert_eq!(unlock_index(mesh), S_OK);
        let mut attrs = null_mut();
        assert_eq!(lock_attributes(mesh, 0, &mut attrs), S_OK);
        attrs.cast::<[u32; 2]>().write_unaligned([4, 2]);
        assert_eq!(unlock_attributes(mesh), S_OK);
        mesh
    }

    #[test]
    fn adjacency_clone_conversion_and_device_error_propagation() {
        unsafe {
            let mut device = TestDevice::new();
            let mesh = populated(&mut device);
            let mut result = [0u32; 6];
            assert_eq!(generate_adjacency(mesh, 0., result.as_mut_ptr()), S_OK);
            assert_eq!(result, [UNUSED, 1, UNUSED, 0, UNUSED, UNUSED]);
            let mut reps = [77u32; 5];
            assert_eq!(to_reps(mesh, result.as_ptr(), reps.as_mut_ptr()), S_OK);
            assert_eq!(reps, [0, 1, 2, 3, 4]);
            let mut round = [0u32; 6];
            assert_eq!(from_reps(mesh, reps.as_ptr(), round.as_mut_ptr()), S_OK);
            assert_eq!(round, result);
            let mut clone = null_mut();
            assert_eq!(clone_fvf(mesh, 0x221, 0x12, device.ptr(), &mut clone), S_OK);
            let mut data = null_mut();
            assert_eq!(lock_vertex(clone, READONLY, &mut data), S_OK);
            assert_eq!(
                data.cast::<[f32; 6]>().add(1).read_unaligned(),
                [1., 0., 1., 0., 0., 0.]
            );
            assert_eq!(unlock_vertex(clone), S_OK);
            assert_eq!(lock_index(clone, READONLY, &mut data), S_OK);
            assert_eq!(data.cast::<[u32; 6]>().read_unaligned(), [0, 1, 2, 2, 1, 3]);
            assert_eq!(unlock_index(clone), S_OK);
            assert_eq!(release(clone), 0);
            assert_eq!(draw_subset(mesh, 2), S_OK);
            assert_eq!(device.draw.get(), (5, 3, 1));
            assert_eq!(draw_subset(mesh, 999), S_OK);
            assert_eq!(device.calls.get(), 1);
            for slot in [87, 100, 104, 82] {
                device.fail.set(slot);
                assert_eq!(draw_subset(mesh, 4), E_FAIL);
            }
            device.fail.set(11);
            assert_eq!(lock_vertex(mesh, 0, &mut data), E_FAIL);
            device.fail.set(111);
            assert_eq!(lock_vertex(mesh, 0, &mut data), D3DERR_INVALIDCALL);
            assert_eq!(unlock_vertex(mesh), D3DERR_INVALIDCALL);
            device.fail.set(12);
            assert_eq!(generate_adjacency(mesh, 0., result.as_mut_ptr()), E_FAIL);
            device.fail.set(0);
            let updated = [
                Element {
                    elem_type: 2,
                    usage: 3,
                    ..Default::default()
                },
                super::super::mesh::END,
            ];
            device.fail.set(186);
            assert_eq!(update_semantics(mesh, updated.as_ptr()), S_OK);
            assert_eq!(draw_subset(mesh, 4), E_FAIL);
            device.fail.set(0);
            assert_eq!(update_semantics(mesh, updated.as_ptr()), S_OK);
            assert_eq!(draw_subset(mesh, 4), S_OK);
            assert_eq!(release(mesh), 0);
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }

    #[test]
    fn optimize_sorts_faces_rewrites_neighbors_and_compacts_stale_vertices() {
        unsafe {
            let mut device = TestDevice::new();
            let mesh = populated(&mut device);
            let mut neighbors = [UNUSED, 1, UNUSED, 0, UNUSED, UNUSED];
            let mut order = [55u32; 2];
            let sort = ATTR_SORT | IGNORE_VERTICES;
            device.fail.set(27);
            assert_eq!(
                optimize_in_place(
                    mesh,
                    sort,
                    neighbors.as_ptr(),
                    neighbors.as_mut_ptr(),
                    order.as_mut_ptr(),
                    null_mut()
                ),
                E_FAIL
            );
            assert_eq!(order, [55, 55]);
            assert_eq!(vertices(mesh), 5);
            device.fail.set(0);
            assert_eq!(
                optimize_in_place(
                    mesh,
                    sort,
                    neighbors.as_ptr(),
                    neighbors.as_mut_ptr(),
                    order.as_mut_ptr(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(order, [1, 0]);
            assert_eq!(neighbors, [1, UNUSED, UNUSED, UNUSED, 0, UNUSED]);
            let mut table = [Range {
                id: 0,
                first_face: 0,
                faces: 0,
                first_vertex: 0,
                vertices: 0,
            }; 2];
            let mut count = 1;
            let untouched = table;
            assert_eq!(
                get_table(mesh, table.as_mut_ptr(), &mut count),
                D3DERR_INVALIDCALL
            );
            assert_eq!(table, untouched);
            assert_eq!(count, 2);
            assert_eq!(
                get_table(mesh, table.as_mut_ptr(), null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(table, untouched);
            assert_eq!(get_table(mesh, table.as_mut_ptr(), &mut count), S_OK);
            assert_eq!(count, 2);
            assert_eq!(
                table[0],
                Range {
                    id: 2,
                    first_face: 0,
                    faces: 1,
                    first_vertex: 1,
                    vertices: 3
                }
            );
            assert_eq!(
                table[1],
                Range {
                    id: 4,
                    first_face: 1,
                    faces: 1,
                    first_vertex: 0,
                    vertices: 3
                }
            );
            let mut p = null_mut();
            assert_eq!(lock_attributes(mesh, READONLY, &mut p), S_OK);
            assert_eq!(p.cast::<[u32; 2]>().read_unaligned(), [2, 4]);
            assert_eq!(unlock_attributes(mesh), S_OK);
            assert_eq!(unlock_attributes(mesh), D3DERR_INVALIDCALL);
            assert_eq!(
                optimize_in_place(mesh, COMPACT, null(), null_mut(), null_mut(), null_mut()),
                S_OK
            );
            assert_eq!(vertices(mesh), 4);
            assert_eq!(
                optimize_in_place(
                    mesh,
                    VERTEX_CACHE,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(release(mesh), 0);
            assert_eq!((device.live.get(), device.refs()), (0, 1));
        }
    }
}
