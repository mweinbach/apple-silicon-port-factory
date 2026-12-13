// SPDX-License-Identifier: LGPL-2.1-or-later
//! ID3DX10Mesh. ABI and IID checked against Wine 12.0-rc2
//! include/d3dx10mesh.h and dlls/d3dx10_43/mesh.c, copyright 2021
//! Nikolay Sivov for CodeWeavers. The DirectX SDK includes pFaceIndex in
//! IntersectSubset, unlike the Wine header. See Microsoft's specification
//! https://learn.microsoft.com/windows/win32/direct3d10/id3dx10mesh-intersectsubset
//!
//! The editable CPU mesh and the committed device buffers have independent
//! lifetimes. Device callbacks run without a registry or mesh lock held.

mod buffer;
mod device;
mod layout;
mod ops;
mod reps;

use self::buffer::Buffer;
use self::layout::Layout;
use crate::com::{guid, name_iid, register_vtable_once, Guid, IID_IUnknown};
use crate::misc::d3dx9_43::{
    checked_range as check,
    image::D3DERR_INVALIDCALL,
    math::D3DXVECTOR3 as Point,
    mesh_object::{self, Interface, Range},
    skin::{copy, storage},
};
use crate::types::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

type Object = *mut c_void;
type Hr<T = ()> = Result<T, HRESULT>;
const IID_MESH: Guid = guid("4020e5c2-1403-4929-883f-e2e849fac195");
const INDEX32: u32 = 1;
const GS: u32 = 4;
const LIMIT: usize = 64 * 1024 * 1024;

fn run(f: impl FnOnce() -> Hr) -> HRESULT {
    f().err().unwrap_or(S_OK)
}

fn length(n: u32, stride: usize) -> Hr<usize> {
    (n as usize)
        .checked_mul(stride)
        .filter(|&size| size <= LIMIT)
        .ok_or(E_OUTOFMEMORY)
}

unsafe fn copied<T: Copy>(p: *const T, n: usize) -> Hr<Vec<T>> {
    check(p, n, false)?;
    let mut out = storage(n)?;
    for i in 0..n {
        out.push(p.add(i).read_unaligned());
    }
    Ok(out)
}

// A result pointer may be unaligned. Check the entire destination span,
// including partial overlaps, before zeroing an output or creating a COM
// reference. Never let the result replace the interface's own vtable.
fn outputs(this: Object, fields: &[(usize, usize)]) -> Hr {
    fn overlaps(a: usize, n: usize, b: usize, m: usize) -> bool {
        a < b.saturating_add(m) && b < a.saturating_add(n)
    }
    for (i, &(at, len)) in fields.iter().enumerate() {
        if at == 0 || len == 0 {
            continue;
        }
        if overlaps(at, len, this as usize, 8)
            || overlaps(at, len, vtable() as usize, 33 * 8)
            || fields[..i]
                .iter()
                .any(|&(p, n)| p != 0 && n != 0 && overlaps(at, len, p, n))
        {
            return Err(E_INVALIDARG);
        }
        check(at as *const u8, len, true)?;
    }
    Ok(())
}

fn output(this: Object, out: *mut Object) -> Hr {
    if out.is_null() {
        return Err(E_POINTER);
    }
    outputs(this, &[(out as usize, 8)])
}

fn words(src: &[u32]) -> Hr<Vec<u8>> {
    let mut bytes = storage(std::mem::size_of_val(src))?;
    for &v in src {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    Ok(bytes)
}

fn bytes(buffer: &Option<Buffer>) -> Hr<Vec<u8>> {
    buffer.as_ref().ok_or(E_INVALIDARG)?.bytes()
}

fn read_words(buffer: &Option<Buffer>, n: usize) -> Hr<Vec<u32>> {
    let bytes = bytes(buffer)?;
    if bytes.len() != n * 4 {
        return Err(E_INVALIDARG);
    }
    let mut out = storage(n)?;
    for v in bytes.chunks_exact(4) {
        out.push(u32::from_le_bytes(v.try_into().unwrap()));
    }
    Ok(out)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Commit {
    buffers: device::Buffers,
    table: Vec<Range>,
    indices_per_face: u32,
}

struct State {
    vertices: u32,
    flags: u32,
    streams: Vec<Option<Buffer>>,
    indices: Option<Buffer>,
    attributes: Option<Buffer>,
    table: Vec<Range>,
    adjacency: Option<Buffer>,
    reps: Option<Buffer>,
}

impl State {
    fn per_face(&self) -> u32 {
        if self.flags & GS != 0 {
            6
        } else {
            3
        }
    }
    fn index_size(&self) -> usize {
        if self.flags & INDEX32 != 0 {
            4
        } else {
            2
        }
    }

    fn vertex_data(&self) -> Hr<Vec<Vec<u8>>> {
        self.streams.iter().map(bytes).collect()
    }

    fn attributes(&self, faces: u32) -> Hr<Vec<u32>> {
        if self.attributes.is_some() {
            return read_words(&self.attributes, faces as usize);
        }
        let mut result = storage(faces as usize)?;
        result.resize(faces as usize, 0);
        for range in &self.table {
            let start = range.first_face as usize;
            result[start..start + range.faces as usize].fill(range.id);
        }
        Ok(result)
    }

    // Mapped buffers may have changed since SetIndexData. Validate them
    // again before using a single guest index for a Rust slice lookup.
    fn triangles(&self, faces: u32, raw: &[u8]) -> Hr<Vec<[u32; 3]>> {
        let width = self.index_size();
        let size = width * self.per_face() as usize;
        if length(faces, size)? != raw.len() {
            return Err(E_INVALIDARG);
        }
        let mut tris = storage(faces as usize)?;
        for triangle in raw.chunks_exact(size) {
            let mut tri = [0; 3];
            for (i, part) in triangle.chunks_exact(width).enumerate() {
                let index = if width == 4 {
                    u32::from_le_bytes(part.try_into().unwrap())
                } else {
                    u16::from_le_bytes(part.try_into().unwrap()) as u32
                };
                if index >= self.vertices {
                    return Err(E_INVALIDARG);
                }
                if self.flags & GS == 0 {
                    tri[i] = index;
                } else if i % 2 == 0 {
                    tri[i / 2] = index;
                }
            }
            tris.push(tri);
        }
        Ok(tris)
    }

    fn faces(&self, n: u32) -> Hr<Vec<[u32; 3]>> {
        self.triangles(n, &bytes(&self.indices)?)
    }

    fn points(&self, layout: &Layout) -> Hr<Vec<Point>> {
        layout.points(
            &bytes(&self.streams[layout.position_slot()])?,
            self.vertices,
        )
    }
}

struct Mesh {
    faces: u32,
    layout: Arc<Layout>,
    state: Mutex<State>,
    committed: Mutex<Option<Arc<Commit>>>,
    device: Arc<Interface>,
}

impl Mesh {
    fn validate(layout: &Layout, vertices: u32, faces: u32, flags: u32) -> Hr {
        if flags & !INDEX32 != 0
            || vertices == 0
            || faces == 0
            || flags & INDEX32 == 0 && vertices > 65536
        {
            return Err(E_INVALIDARG);
        }
        length(vertices, layout.strides.iter().map(|&s| s as usize).sum())?;
        length(faces, 12)?;
        Ok(())
    }

    fn snapshot(&self) -> Hr<Arc<Commit>> {
        lock(&self.committed).as_ref().cloned().ok_or(E_INVALIDARG)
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
    if output(this, out).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if check(iid, 1, false).is_err() {
        return E_POINTER;
    }
    if ![IID_MESH, IID_IUnknown].contains(&iid.read_unaligned()) {
        return E_NOINTERFACE;
    }
    if add_ref(this) == 0 {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(this);
    S_OK
}

unsafe extern "win64" fn faces(this: Object) -> u32 {
    object(this).map_or(0, |mesh| mesh.faces)
}
unsafe extern "win64" fn vertices(this: Object) -> u32 {
    object(this).map_or(0, |mesh| lock(&mesh.state).vertices)
}
unsafe extern "win64" fn buffers(this: Object) -> u32 {
    object(this).map_or(0, |mesh| mesh.layout.strides.len() as u32)
}
unsafe extern "win64" fn flags(this: Object) -> u32 {
    object(this).map_or(0, |mesh| lock(&mesh.state).flags)
}
unsafe extern "win64" fn description(
    this: Object,
    out: *mut *const c_void,
    n: *mut u32,
) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        if out.is_null() || n.is_null() {
            return Err(E_POINTER);
        }
        outputs(this, &[(out as usize, 8), (n as usize, 4)])?;
        let (data, count) = mesh.layout.description();
        out.write_unaligned(data);
        n.write_unaligned(count);
        Ok(())
    })
}

unsafe extern "win64" fn set_vertices(this: Object, index: u32, data: *const c_void) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let stride = *mesh
            .layout
            .strides
            .get(index as usize)
            .ok_or(E_INVALIDARG)?;
        let mut state = lock(&mesh.state);
        let n = length(state.vertices, stride as usize)?;
        let slot = &mut state.streams[index as usize];
        if slot.as_ref().is_some_and(Buffer::mapped) {
            return Err(D3DERR_INVALIDCALL);
        }
        *slot = Some(Buffer::new(copied(data.cast(), n)?)?);
        Ok(())
    })
}

unsafe extern "win64" fn set_indices(this: Object, data: *const c_void, count: u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let mut state = lock(&mesh.state);
        if count != mesh.faces * state.per_face() {
            return Err(E_INVALIDARG);
        }
        if state.indices.as_ref().is_some_and(Buffer::mapped) {
            return Err(D3DERR_INVALIDCALL);
        }
        let raw = copied(data.cast(), length(count, state.index_size())?)?;
        state.triangles(mesh.faces, &raw)?;
        state.indices = Some(Buffer::new(raw)?);
        Ok(())
    })
}

unsafe fn get_cpu(
    this: Object,
    out: *mut Object,
    select: impl FnOnce(&State) -> Option<&Buffer>,
) -> Hr {
    output(this, out)?;
    let mesh = object(this)?;
    let state = lock(&mesh.state);
    let Some(buffer) = select(&state) else {
        out.write_unaligned(null_mut());
        return Err(E_INVALIDARG);
    };
    buffer.give(out)
}

unsafe extern "win64" fn get_vertices(this: Object, index: u32, out: *mut Object) -> HRESULT {
    run(|| get_cpu(this, out, |s| s.streams.get(index as usize)?.as_ref()))
}
unsafe extern "win64" fn get_indices(this: Object, out: *mut Object) -> HRESULT {
    run(|| get_cpu(this, out, |s| s.indices.as_ref()))
}
unsafe extern "win64" fn get_attributes(this: Object, out: *mut Object) -> HRESULT {
    run(|| get_cpu(this, out, |s| s.attributes.as_ref()))
}
unsafe extern "win64" fn get_adjacency(this: Object, out: *mut Object) -> HRESULT {
    run(|| get_cpu(this, out, |s| s.adjacency.as_ref()))
}
unsafe extern "win64" fn get_reps(this: Object, out: *mut Object) -> HRESULT {
    run(|| get_cpu(this, out, |s| s.reps.as_ref()))
}

unsafe fn replace_words(
    slot: &mut Option<Buffer>,
    src: *const u32,
    n: u32,
    valid: impl Fn(u32) -> bool,
) -> Hr {
    if slot.as_ref().is_some_and(Buffer::mapped) {
        return Err(D3DERR_INVALIDCALL);
    }
    let input = copied(src, n as usize)?;
    if !input.iter().copied().all(valid) {
        return Err(E_INVALIDARG);
    }
    *slot = Some(Buffer::new(words(&input)?)?);
    Ok(())
}

unsafe extern "win64" fn set_attributes(this: Object, data: *const u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let mut state = lock(&mesh.state);
        replace_words(&mut state.attributes, data, mesh.faces, |_| true)
    })
}
unsafe extern "win64" fn set_adjacency(this: Object, data: *const u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let mut state = lock(&mesh.state);
        replace_words(&mut state.adjacency, data, mesh.faces * 3, |a| {
            a == u32::MAX || a < mesh.faces
        })
    })
}
unsafe extern "win64" fn set_reps(this: Object, data: *const u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let mut state = lock(&mesh.state);
        let n = state.vertices;
        replace_words(&mut state.reps, data, n, |v| v < n)
    })
}

unsafe extern "win64" fn set_table(this: Object, data: *const Range, count: u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        if count > mesh.faces {
            return Err(E_INVALIDARG);
        }
        let ranges = copied(data, count as usize)?;
        let mut state = lock(&mesh.state);
        let mut sorted = copy(&ranges)?;
        sorted.sort_unstable_by_key(|r| r.first_face);
        let mut end = 0;
        for r in sorted {
            if r.faces == 0
                || r.first_face < end
                || r.first_face > mesh.faces
                || r.faces > mesh.faces - r.first_face
                || r.first_vertex > state.vertices
                || r.vertices > state.vertices - r.first_vertex
            {
                return Err(E_INVALIDARG);
            }
            end = r.first_face + r.faces;
        }
        state.table = ranges;
        Ok(())
    })
}

unsafe extern "win64" fn get_table(this: Object, data: *mut Range, count: *mut u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        if count.is_null() {
            return Err(E_POINTER);
        }
        let state = lock(&mesh.state);
        let n = state.table.len();
        outputs(
            this,
            &[
                (count as usize, 4),
                (data as usize, n * std::mem::size_of::<Range>()),
            ],
        )?;
        if !data.is_null() {
            if (count.read_unaligned() as usize) < n {
                count.write_unaligned(n as u32);
                return Err(E_INVALIDARG);
            }
            for (i, &r) in state.table.iter().enumerate() {
                data.add(i).write_unaligned(r);
            }
        }
        count.write_unaligned(n as u32);
        Ok(())
    })
}

unsafe extern "win64" fn from_table(this: Object) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let mut state = lock(&mesh.state);
        if state.table.is_empty() {
            return Err(E_INVALIDARG);
        }
        if state.attributes.as_ref().is_some_and(Buffer::mapped) {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut out = storage(mesh.faces as usize)?;
        out.resize(mesh.faces as usize, 0);
        for r in &state.table {
            let start = r.first_face as usize;
            out[start..start + r.faces as usize].fill(r.id);
        }
        state.attributes = Some(Buffer::new(words(&out)?)?);
        Ok(())
    })
}

unsafe extern "win64" fn discard(this: Object, mask: u32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        if mask & !31 != 0 {
            return Err(E_INVALIDARG);
        }
        {
            let mut state = lock(&mesh.state);
            if mask & 1 != 0 {
                state.attributes = None;
            }
            if mask & 2 != 0 {
                state.table.clear();
            }
            if mask & 4 != 0 {
                state.reps = None;
            }
            if mask & 8 != 0 {
                state.adjacency = None;
            }
        }
        if mask & 16 != 0 {
            let detached = lock(&mesh.committed).take();
            drop(detached);
        }
        Ok(())
    })
}

unsafe extern "win64" fn commit(this: Object) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let (vertices, indices, table, flags, per_face) = {
            let state = lock(&mesh.state);
            let vertices = state.vertex_data()?;
            let indices = bytes(&state.indices)?;
            let tris = state.triangles(mesh.faces, &indices)?;
            let table = if state.table.is_empty() {
                mesh_object::ranges(&tris, &state.attributes(mesh.faces)?)?
            } else {
                copy(&state.table)?
            };
            (vertices, indices, table, state.flags, state.per_face())
        };
        let buffers = device::commit(
            mesh.device.ptr(),
            &vertices,
            &indices,
            flags & INDEX32 != 0,
            flags & GS != 0,
        )?;
        let new = Arc::new(Commit {
            buffers,
            table,
            indices_per_face: per_face,
        });
        let old = lock(&mesh.committed).replace(new);
        drop(old);
        Ok(())
    })
}

unsafe fn draw(this: Object, id: u32, instance: Option<(u32, u32)>) -> Hr {
    let mesh = object(this)?;
    let committed = mesh.snapshot()?;
    let mut spans = storage(committed.table.len())?;
    for range in committed.table.iter().filter(|r| r.id == id) {
        spans.push((
            range.first_face * committed.indices_per_face,
            range.faces * committed.indices_per_face,
        ));
    }
    committed
        .buffers
        .draw(mesh.device.ptr(), &mesh.layout.strides, &spans, instance)
}
unsafe extern "win64" fn subset(this: Object, id: u32) -> HRESULT {
    run(|| draw(this, id, None))
}
unsafe extern "win64" fn instanced(this: Object, id: u32, instances: u32, start: u32) -> HRESULT {
    run(|| draw(this, id, Some((instances, start))))
}

unsafe fn get_device(this: Object, slot: Option<u32>, out: *mut Object) -> Hr {
    output(this, out)?;
    let mesh = object(this)?;
    let committed = mesh
        .snapshot()
        .inspect_err(|_| out.write_unaligned(null_mut()))?;
    committed.buffers.get(slot, out)
}
unsafe extern "win64" fn device_vertices(this: Object, slot: u32, out: *mut Object) -> HRESULT {
    run(|| get_device(this, Some(slot), out))
}
unsafe extern "win64" fn device_indices(this: Object, out: *mut Object) -> HRESULT {
    run(|| get_device(this, None, out))
}

fn vtable() -> *const usize {
    use self::ops::generate;
    static TABLE: OnceLock<[usize; 33]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID_MESH, "ID3DX10Mesh");
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            faces as *const () as usize,
            vertices as *const () as usize,
            buffers as *const () as usize,
            flags as *const () as usize,
            description as *const () as usize,
            set_vertices as *const () as usize,
            get_vertices as *const () as usize,
            set_indices as *const () as usize,
            get_indices as *const () as usize,
            set_attributes as *const () as usize,
            get_attributes as *const () as usize,
            set_table as *const () as usize,
            get_table as *const () as usize,
            crate::bridge_entry!(generate) as usize,
            ops::geometry as *const () as usize,
            set_adjacency as *const () as usize,
            get_adjacency as *const () as usize,
            set_reps as *const () as usize,
            get_reps as *const () as usize,
            discard as *const () as usize,
            ops::duplicate as *const () as usize,
            ops::optimize as *const () as usize,
            from_table as *const () as usize,
            ops::intersect as *const () as usize,
            ops::intersect_subset as *const () as usize,
            commit as *const () as usize,
            subset as *const () as usize,
            instanced as *const () as usize,
            device_vertices as *const () as usize,
            device_indices as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn D3DX10CreateMesh(
    device: Object,
    description: *const c_void,
    count: u32,
    position: *const u8,
    vertices: u32,
    faces: u32,
    flags: u32,
    out: *mut Object,
) -> HRESULT {
    run(|| {
        output(device, out)?;
        out.write_unaligned(null_mut());
        if device.is_null() {
            return Err(E_INVALIDARG);
        }
        let layout = Arc::new(Layout::parse(description, count, position)?);
        Mesh::validate(&layout, vertices, faces, flags)?;
        let state = State {
            vertices,
            flags,
            streams: (0..layout.strides.len()).map(|_| None).collect(),
            indices: None,
            attributes: None,
            table: Vec::new(),
            adjacency: None,
            reps: None,
        };
        let mesh = Mesh {
            faces,
            layout,
            state: Mutex::new(state),
            committed: Mutex::new(None),
            device: Arc::new(Interface::retain(device)?),
        };
        publish(mesh, out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[repr(C)]
    struct Device {
        table: *const usize,
        refs: u32,
    }

    unsafe extern "win64" fn retain(device: *mut Device) -> u32 {
        (*device).refs += 1;
        (*device).refs
    }

    unsafe extern "win64" fn drop_ref(device: *mut Device) -> u32 {
        (*device).refs -= 1;
        (*device).refs
    }

    impl Device {
        fn new() -> Self {
            static TABLE: OnceLock<[usize; 72]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                let mut slots = [0; 72];
                slots[1] = retain as *const () as usize;
                slots[2] = drop_ref as *const () as usize;
                slots
            });
            Self { table, refs: 1 }
        }
        fn ptr(&mut self) -> Object {
            std::ptr::from_mut(self).cast()
        }
    }

    type Factory = unsafe extern "win64" fn(
        Object,
        *const c_void,
        u32,
        *const u8,
        u32,
        u32,
        u32,
        *mut Object,
    ) -> HRESULT;
    fn declaration() -> [u64; 4] {
        [b"POSITION\0".as_ptr() as u64, 6 << 32, 0, 0]
    }

    #[test]
    fn typed_mesh_factory_registered_with_eight_win64_arguments() {
        unsafe {
            let create: Factory =
                std::mem::transmute(crate::lookup("d3dx10_43.dll", "D3DX10CreateMesh").unwrap());
            let mut d = Device::new();
            let mut mesh = null_mut();
            assert_eq!(
                create(
                    d.ptr(),
                    declaration().as_ptr().cast(),
                    1,
                    null(),
                    4,
                    2,
                    INDEX32,
                    &mut mesh
                ),
                S_OK
            );
            assert_eq!(mesh.cast::<*const usize>().read_unaligned(), vtable());
            assert_eq!(
                (vertices(mesh), faces(mesh), flags(mesh), buffers(mesh)),
                (4, 2, INDEX32, 1)
            );
            let mut queried = null_mut();
            assert_eq!(query(mesh, &IID_MESH, &mut queried), S_OK);
            assert_eq!(queried, mesh);
            assert_eq!(release(queried), 1);
            assert_eq!(release(mesh), 0);
            assert_eq!(d.refs, 1);
        }
    }

    #[test]
    fn invalid_declarations_dead_handles_and_overlapping_outputs_fail_before_publication() {
        unsafe {
            let mut device = Device::new();
            let d = device.ptr();
            let mut mesh = null_mut();
            let decl = declaration();
            let p = decl.as_ptr().cast();
            let address = device.table;
            assert!(D3DX10CreateMesh(d, p, 1, null(), 3, 1, 0, d.cast()) < 0);
            assert_eq!(device.table, address);
            for (n, v, f, options) in [
                (0, 3, 1, 0),
                (17, 3, 1, 0),
                (1, 65537, 1, 0),
                (1, 3, 0, 1),
                (1, 3, 1, GS),
                (1, u32::MAX, 1, 1),
                (1, 5, u32::MAX, 0),
            ] {
                assert!(D3DX10CreateMesh(d, p, n, null(), v, f, options, &mut mesh) < 0);
                assert!(mesh.is_null());
                assert_eq!(device.refs, 1);
            }
            let mut odd = [0xaau8; 34];
            odd.as_mut_ptr()
                .add(1)
                .cast::<[u64; 4]>()
                .write_unaligned(decl);
            let mut guard = [0x55u8; 10];
            let out = guard.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(
                D3DX10CreateMesh(d, odd.as_ptr().add(1).cast(), 1, null(), 3, 1, 0, out),
                S_OK
            );
            mesh = out.read_unaligned();
            assert_eq!((guard[0], guard[9]), (0x55, 0x55));
            assert_eq!(device.refs, 2);
            assert!(query(mesh, &IID_MESH, mesh.cast()) < 0);
            assert!(get_indices(mesh, mesh.cast::<u8>().add(1).cast()) < 0);
            assert!(device_indices(mesh, mesh.cast()) < 0);
            assert_eq!(mesh.cast::<*const usize>().read_unaligned(), vtable());
            assert!(set_indices(mesh, 1usize as *const c_void, 3) < 0);
            assert!(set_indices(mesh, [0u16, 1, 3].as_ptr().cast(), 3) < 0);
            assert!(set_vertices(mesh, 0, 1usize as *const c_void) < 0);
            let mut count = 0;
            assert!(description(mesh, (&mut count as *mut u32).cast(), &mut count) < 0);
            assert_eq!(count, 0);
            assert_eq!(release(mesh), 0);
            assert_eq!(device.refs, 1);
            assert_eq!((add_ref(mesh), release(mesh), vertices(mesh)), (0, 0, 0));
            assert!(set_vertices(mesh, 0, null()) < 0);
        }
    }

    #[test]
    fn optimize_keeps_point_classes_without_an_adjacency_buffer() {
        unsafe {
            let mut d = Device::new();
            let mut mesh = null_mut();
            assert_eq!(
                D3DX10CreateMesh(
                    d.ptr(),
                    declaration().as_ptr().cast(),
                    1,
                    null(),
                    5,
                    1,
                    0,
                    &mut mesh
                ),
                S_OK
            );
            let points = [[0f32; 3]; 5];
            assert_eq!(set_vertices(mesh, 0, points.as_ptr().cast()), S_OK);
            assert_eq!(set_indices(mesh, [1u16, 2, 4].as_ptr().cast(), 3), S_OK);
            assert_eq!(set_reps(mesh, [0, 0, 2, 3, 0].as_ptr()), S_OK);
            assert_eq!(
                ops::optimize(mesh, 0x0100_0000, null_mut(), null_mut()),
                S_OK
            );
            assert_eq!(vertices(mesh), 3);
            assert_eq!(
                read_words(&lock(&object(mesh).unwrap().state).reps, 3).unwrap(),
                [0, 1, 0]
            );
            assert_eq!(release(mesh), 0);
            assert_eq!(d.refs, 1);
        }
    }

    #[test]
    fn cpu_mesh_adjacency_xmm1_intersection_and_transactional_optimization() {
        unsafe {
            let mut d = Device::new();
            let mut mesh = null_mut();
            assert_eq!(
                D3DX10CreateMesh(
                    d.ptr(),
                    declaration().as_ptr().cast(),
                    1,
                    null(),
                    7,
                    2,
                    0,
                    &mut mesh
                ),
                S_OK
            );
            // Vertex 3 is close to 2 on the opposite edge. A poisoned RCX-
            // independent RDX slot must not substitute for XMM1's epsilon.
            let points = [
                [0f32, 0., 0.],
                [1., 0., 0.],
                [0., 1., 0.],
                [0., 1.01, 0.],
                [1., 0., 0.],
                [1., 1., 0.],
                [7., 7., 7.],
            ];
            let indices = [0u16, 1, 2, 3, 4, 5];
            assert_eq!(set_vertices(mesh, 0, points.as_ptr().cast()), S_OK);
            assert_eq!(set_indices(mesh, indices.as_ptr().cast(), 6), S_OK);
            assert_eq!(set_attributes(mesh, [4, 2].as_ptr()), S_OK);
            assert_eq!(ops::generate(mesh, 0.), S_OK);
            assert_eq!(
                read_words(&lock(&object(mesh).unwrap().state).adjacency, 6).unwrap(),
                [u32::MAX; 6]
            );
            #[cfg(target_arch = "aarch64")]
            let hr = ops::generate::bridge(
                mesh as u64,
                u64::MAX,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0.,
                f64::from_bits(0xabcd_eeee_0000_0000 | 0.02f32.to_bits() as u64),
                0.,
                0.,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let hr = ops::generate(mesh, 0.02);
            assert_eq!(hr, S_OK);
            let u = u32::MAX;
            assert_eq!(
                read_words(&lock(&object(mesh).unwrap().state).adjacency, 6).unwrap(),
                [u, 1, u, 0, u, u]
            );
            let mut hit = 0;
            let mut face = u;
            let mut dist = 0.;
            let pos = Point {
                x: 0.25,
                y: 0.125,
                z: 3.,
            };
            let dir = Point {
                x: 0.,
                y: 0.,
                z: -1.,
            };
            assert_eq!(
                ops::intersect_subset(
                    mesh,
                    4,
                    &pos,
                    &dir,
                    &mut hit,
                    &mut face,
                    null_mut(),
                    null_mut(),
                    &mut dist,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!((hit, face, dist), (1, 0, 3.));
            let mut order = [u; 2];
            assert!(
                ops::optimize(
                    mesh,
                    0x03000000,
                    order.as_mut_ptr(),
                    order.as_mut_ptr().cast()
                ) < 0
            );
            assert_eq!(order, [u; 2]);
            assert_eq!(vertices(mesh), 7);
            assert_eq!(
                ops::optimize(mesh, 0x03000000, order.as_mut_ptr(), null_mut()),
                S_OK
            );
            assert_eq!(order, [1, 0]);
            assert_eq!(vertices(mesh), 6);
            assert_eq!(ops::geometry(mesh), S_OK);
            assert_eq!(flags(mesh), GS);
            assert_eq!(
                bytes(&lock(&object(mesh).unwrap().state).indices)
                    .unwrap()
                    .len(),
                24
            );
            // No device resource slot was supplied. There is no successful
            // upload or draw to report, and no acquired device buffer.
            assert!(commit(mesh) < 0);
            let mut output = mesh;
            assert!(device_indices(mesh, &mut output) < 0);
            assert!(output.is_null());
            assert!(subset(mesh, 2) < 0);
            assert_eq!(release(mesh), 0);
            assert_eq!(d.refs, 1);
        }
    }
}
