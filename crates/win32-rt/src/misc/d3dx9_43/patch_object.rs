// SPDX-License-Identifier: LGPL-2.1-or-later
//! ID3DXPatchMesh. Wine 12.0-rc2 include/d3dx9mesh.h defines the IID and
//! 26 slots. The two factories are unimplemented in dlls/d3dx9_36.
//! See Microsoft Learn D3DXCreatePatchMesh, D3DXCreateNPatchMesh,
//! D3DXPATCHINFO, ID3DXPatchMesh, D3DDECLMETHOD and Displacement Mapping.
//!
//! A patch mesh contains control vertices and 16-bit indices. Output meshes
//! contain the sampled surfaces, with separate triangle and vertex counts.
//! The two representations use different declarations for generated fields.

use super::adjacency;
use super::filter;
use super::imt::Grid;
use super::math::D3DXVECTOR3;
use super::mesh::{Layout, END, MAX_DECLARATION, TYPE_SIZE};
use super::mesh_cpu::{self, Mesh, BASE_LOCK_INDEX, BASE_LOCK_VERTEX};
use super::mesh_object::{convert_vertices, index_bytes, Interface, MAX_BUFFER};
use super::mesh_parts::{device, Geometry};
use super::requirements::Kind;
use super::tessellate::{point, read, triangles, Declarations, Sampler};
use super::{checked_range as check, D3DERR_INVALIDCALL, D3DVERTEXELEMENT9 as Element};
use crate::com::{guid, name_iid, register_vtable_once, Guid, IID_IUnknown};
use crate::types::{E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

const IID: Guid = guid("3ce6cc22-dbf2-44f4-894d-f9c34a337139");
const RECT: u32 = 1;
const TRI: u32 = 2;
const NPATCH: u32 = 3;
const SYSTEM_MEMORY: u32 = 0x110;
const READONLY: u32 = 0x10;
const BOUNDARY: u32 = u32::MAX;
type Object = *mut c_void;
type Hr<T = ()> = Result<T, HRESULT>;
type Info = [u32; 3]; // D3DXPATCHINFO: PatchType, Degree, Basis
type Positions = [f64; 3];

fn run(f: impl FnOnce() -> Hr) -> HRESULT {
    f().err().unwrap_or(S_OK)
}

fn extent(count: usize, stride: usize) -> Hr<usize> {
    if count == 0 || stride == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    count
        .checked_mul(stride)
        .filter(|&n| n <= MAX_BUFFER)
        .ok_or(E_OUTOFMEMORY)
}

fn reserve<T>(count: usize) -> Hr<Vec<T>> {
    if count > MAX_BUFFER / size_of::<T>() {
        return Err(E_OUTOFMEMORY);
    }
    mesh_cpu::reserve(count)
}

fn copy<T: Copy>(input: &[T]) -> Hr<Vec<T>> {
    let mut out = reserve(input.len())?;
    out.extend_from_slice(input);
    Ok(out)
}

unsafe fn reset(out: *mut Object) -> Hr {
    check(out, 1, true)?;
    out.write_unaligned(null_mut());
    Ok(())
}

fn overlaps(a: usize, an: usize, b: usize, bn: usize) -> bool {
    a < b.saturating_add(bn) && b < a.saturating_add(an)
}

// D3DXPATCHINFO, unlike D3DTRIPATCH_INFO, permits quadratic patches.
// A patch mesh stores one control net per patch, with shared points
// represented by repeating indices in the control index buffer.
#[derive(Clone, Copy)]
struct Description {
    info: Info,
    points: usize,
    count: usize,
    controls: usize,
    decl: Declarations,
    layout: Layout,
    bytes: [usize; 2],
}

impl Description {
    unsafe fn new(info: Info, count: u32, points: u32, decl: *const Element) -> Hr<Self> {
        let [kind, degree, basis] = info;
        let controls = match (kind, degree, basis) {
            (RECT, 2 | 3 | 5, 0 | 1) | (RECT, 3, 2) => (degree + 1) * (degree + 1),
            (TRI, 2 | 3 | 5, 0) => (degree + 1) * (degree + 2) / 2,
            (NPATCH, 3, 0) => 3,
            _ => return Err(D3DERR_INVALIDCALL),
        } as usize;
        let count = count as usize;
        let points = points as usize;
        if points > u16::MAX as usize + 1 {
            return Err(D3DERR_INVALIDCALL);
        }
        let decl = Declarations::for_mesh(decl, kind == NPATCH)?;
        // Keep one physical field per storage location. A generated normal
        // or displacement lookup may reuse another attribute's source bytes.
        let mut fields = [END; MAX_DECLARATION];
        let mut n = 0;
        for &e in &decl.input[..decl.output.count] {
            if matches!(e.method, 4 | 6) {
                continue;
            }
            let start = e.offset as usize;
            let end = start + TYPE_SIZE[e.elem_type as usize] as usize;
            if let Some(old) = fields[..n].iter_mut().find(|o| o.offset == e.offset) {
                if old.elem_type != e.elem_type || (old.method == 0 && e.method == 0) {
                    return Err(D3DERR_INVALIDCALL);
                }
                if e.method == 0 {
                    *old = e;
                }
                continue;
            }
            if fields[..n].iter().any(|o| {
                let i = o.offset as usize;
                i < end && start < i + TYPE_SIZE[o.elem_type as usize] as usize
            }) {
                return Err(D3DERR_INVALIDCALL);
            }
            fields[n] = e;
            n += 1;
        }
        for e in &mut fields[..n] {
            e.method = 0;
        }
        let layout = Layout::read(fields.as_ptr())?;
        if layout.stride != decl.stride {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut required = [false; 2];
        for e in &decl.input[..decl.output.count] {
            let slot = match (e.method, e.usage, e.usage_index) {
                (0, 0, 0) => 0,
                (0, 3, 0) => 1,
                _ => continue,
            };
            if required[slot] || !matches!(e.elem_type,2..=5|7|8|10|12..=14|16) {
                return Err(D3DERR_INVALIDCALL);
            }
            required[slot] = true;
        }
        if !required[0] || kind == NPATCH && !required[1] {
            return Err(D3DERR_INVALIDCALL);
        }
        let bytes = [extent(points, layout.stride)?, extent(count, controls * 2)?];
        Ok(Self {
            info,
            points,
            count,
            controls,
            decl,
            layout,
            bytes,
        })
    }

    fn corners(&self) -> &'static [usize] {
        match (self.info[0], self.info[1]) {
            (RECT, 2) => &[0, 2, 8, 6],
            (RECT, 3) => &[0, 3, 15, 12],
            (RECT, 5) => &[0, 5, 35, 30],
            (TRI, 2) => &[0, 3, 5],
            (TRI, 3) => &[0, 6, 9],
            (TRI, 5) => &[0, 15, 20],
            _ => &[0, 1, 2],
        }
    }

    fn field(&self, usage: u8) -> Hr<Element> {
        self.layout
            .attributes()
            .iter()
            .copied()
            .find(|e| e.usage == usage && e.usage_index == 0)
            .ok_or(D3DERR_INVALIDCALL)
    }

    fn tess_size(&self, segments: usize) -> Hr<[usize; 2]> {
        let square = self.info[0] == RECT;
        let triangles = segments * segments * if square { 2 } else { 1 };
        let points = if square {
            (segments + 1) * (segments + 1)
        } else {
            point(segments + 1, 0)
        };
        let total = [self.count * triangles, self.count * points];
        if total.iter().any(|&n| n > u32::MAX as usize) {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(total)
    }
}

#[derive(Clone)]
struct Displacement {
    texture: Option<Arc<Interface>>,
    // D3DTEXTUREFILTERTYPE min/mag/mip, D3DTEXTUREADDRESS, LOD bias.
    state: [u32; 5],
}

impl Default for Displacement {
    fn default() -> Self {
        Self {
            texture: None,
            state: [1, 1, 0, 1, 0],
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Lock {
    #[default]
    Free,
    Pending,
    Held,
}

struct Data {
    buffers: [Arc<Interface>; 2],
    attributes: Vec<u32>,
    locks: [Lock; 3],
    busy: bool,
    neighbors: Option<Arc<Vec<u32>>>,
    displacement: Displacement,
}

struct PatchMesh {
    desc: Description,
    options: u32,
    device: Interface,
    data: Mutex<Data>,
}

// Pin the state without holding a mutex across any call to a caller-owned
// device, vertex buffer, texture or destination ID3DXMesh.
struct Operation<'a>(&'a PatchMesh);
impl Drop for Operation<'_> {
    fn drop(&mut self) {
        self.0.data().busy = false;
    }
}

impl Drop for PatchMesh {
    fn drop(&mut self) {
        let data = self.data.get_mut().unwrap_or_else(|e| e.into_inner());
        for (i, b) in data.buffers.iter().enumerate() {
            if data.locks[i] == Lock::Held {
                unsafe {
                    let _ = b.request(12, []);
                }
            }
        }
    }
}

impl PatchMesh {
    unsafe fn create(desc: Description, options: u32, device: Interface) -> Hr<Self> {
        // Index storage is always 16-bit. Independently writable buffers
        // cannot use D3DXMESH_VB_SHARE or D3DXMESH_USEHWONLY.
        if options & 0xfffe_3001 != 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut attributes = reserve(desc.count)?;
        attributes.resize(desc.count, 0);
        let vertex = device.create_buffer(false, desc.bytes[0], options, desc.layout.fvf)?;
        let index = device.create_buffer(true, desc.bytes[1], options, 0)?;
        Ok(Self {
            desc,
            device,
            options,
            data: Mutex::new(Data {
                buffers: [Arc::new(vertex), Arc::new(index)],
                attributes,
                locks: [Lock::Free; 3],
                busy: false,
                neighbors: None,
                displacement: Displacement::default(),
            }),
        })
    }

    fn data(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn begin(&self) -> Hr<Operation<'_>> {
        let mut data = self.data();
        if data.busy || data.locks.iter().any(|&state| state != Lock::Free) {
            return Err(D3DERR_INVALIDCALL);
        }
        data.busy = true;
        Ok(Operation(self))
    }

    unsafe fn fill(&self, vertices: &[u8], indices: &[u8], attributes: Vec<u32>) -> Hr {
        if [vertices.len(), indices.len()] != self.desc.bytes || attributes.len() != self.desc.count
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let buffers = self.data().buffers.clone();
        buffers[0].fill(vertices)?;
        buffers[1].fill(indices)?;
        self.data().attributes = attributes;
        Ok(())
    }

    unsafe fn lock(&self, slot: usize, flags: u32, out: *mut Object) -> Hr {
        reset(out)?;
        if flags & !0xa810 != 0 || flags & 0x2010 == 0x2010 {
            return Err(D3DERR_INVALIDCALL);
        }
        let buffer = {
            let mut data = self.data();
            if data.busy || data.locks[slot] != Lock::Free {
                return Err(D3DERR_INVALIDCALL);
            }
            if slot == 2 {
                data.locks[2] = Lock::Held;
                out.write_unaligned(data.attributes.as_mut_ptr().cast());
                return Ok(());
            }
            data.locks[slot] = Lock::Pending;
            data.buffers[slot].clone()
        };
        let result = buffer.lock(self.desc.bytes[slot], flags).and_then(|p| {
            if let Err(e) = check(out, 1, true) {
                let _ = buffer.request(12, []);
                return Err(e);
            }
            out.write_unaligned(p.cast());
            Ok(())
        });
        let mut data = self.data();
        data.locks[slot] = if result.is_ok() {
            Lock::Held
        } else {
            Lock::Free
        };
        if result.is_ok() && flags & READONLY == 0 {
            data.neighbors = None;
        }
        result
    }

    unsafe fn unlock(&self, slot: usize) -> Hr {
        let buffer = {
            let mut data = self.data();
            if data.locks[slot] != Lock::Held {
                return Err(D3DERR_INVALIDCALL);
            }
            if slot == 2 {
                data.locks[slot] = Lock::Free;
                return Ok(());
            }
            data.locks[slot] = Lock::Pending;
            data.buffers[slot].clone()
        };
        let result = buffer.request(12, []);
        self.data().locks[slot] = Lock::Free;
        result
    }
}

// The guest sees an ordinary one-pointer COM header. Look up state by the
// issued address, and hold an Arc for calls reentered through a guest buffer.
struct Entry {
    _header: Box<usize>,
    refs: u32,
    mesh: Arc<PatchMesh>,
}
fn objects() -> MutexGuard<'static, HashMap<usize, Entry>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Entry>>> = OnceLock::new();
    TABLE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn object(this: Object) -> Hr<Arc<PatchMesh>> {
    objects()
        .get(&(this as usize))
        .map(|e| e.mesh.clone())
        .ok_or(D3DERR_INVALIDCALL)
}

unsafe fn publish(mesh: PatchMesh, out: *mut Object) -> Hr {
    check(out, 1, true)?;
    let mut header = Box::new(vtable() as usize);
    let address = addr_of_mut!(*header) as usize;
    let mut objects = objects();
    objects.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    objects.insert(
        address,
        Entry {
            _header: header,
            refs: 1,
            mesh: Arc::new(mesh),
        },
    );
    out.write_unaligned(address as Object);
    Ok(())
}

unsafe extern "win64" fn retain(this: Object) -> u32 {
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
    let entry = map.remove(&(this as usize));
    drop(map);
    drop(entry);
    0
}
unsafe extern "win64" fn query(this: Object, iid: *const Guid, out: *mut Object) -> HRESULT {
    if reset(out).is_err() || check(iid, 1, false).is_err() {
        return E_POINTER;
    }
    if ![IID, IID_IUnknown].contains(&iid.read_unaligned()) {
        return E_NOINTERFACE;
    }
    if retain(this) == 0 {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(this);
    S_OK
}

unsafe extern "win64" fn num_patches(this: Object) -> u32 {
    object(this).map_or(0, |p| p.desc.count as u32)
}
unsafe extern "win64" fn num_vertices(this: Object) -> u32 {
    object(this).map_or(0, |p| p.desc.points as u32)
}
unsafe extern "win64" fn control_count(this: Object) -> u32 {
    object(this).map_or(0, |p| p.desc.controls as u32)
}
unsafe extern "win64" fn options(this: Object) -> u32 {
    // ID3DXPatchMesh::GetOptions returns the D3DXPATCHMESHTYPE.
    object(this).map_or(0, |p| p.desc.info[0])
}
unsafe extern "win64" fn get_declaration(this: Object, out: *mut Element) -> HRESULT {
    run(|| {
        let p = object(this)?;
        let n = p.desc.decl.output.count + 1;
        check(out, n, true)?;
        for (i, &e) in p.desc.decl.input[..n].iter().enumerate() {
            out.add(i).write_unaligned(e);
        }
        Ok(())
    })
}
unsafe extern "win64" fn get_info(this: Object, out: *mut Info) -> HRESULT {
    run(|| {
        let p = object(this)?;
        check(out, 1, true)?;
        out.write_unaligned(p.desc.info);
        Ok(())
    })
}
unsafe extern "win64" fn get_device(this: Object, out: *mut Object) -> HRESULT {
    run(|| {
        reset(out)?;
        object(this)?.device.give(out)
    })
}
unsafe extern "win64" fn get_buffer<const SLOT: usize>(this: Object, out: *mut Object) -> HRESULT {
    run(|| {
        reset(out)?;
        let p = object(this)?;
        let buffer = p.data().buffers[SLOT].clone();
        buffer.give(out)
    })
}
unsafe extern "win64" fn lock<const SLOT: usize>(
    this: Object,
    flags: u32,
    out: *mut Object,
) -> HRESULT {
    run(|| object(this)?.lock(SLOT, flags, out))
}
unsafe extern "win64" fn unlock<const SLOT: usize>(this: Object) -> HRESULT {
    run(|| object(this)?.unlock(SLOT))
}

// Unlike standalone functions taking a segment count, the patch object
// takes the number of new vertices inserted *between* the two endpoints.
fn segments(level: f32) -> Hr<usize> {
    if !level.is_finite() || level <= 0. || level > 32. {
        return Err(D3DERR_INVALIDCALL);
    }
    if level.fract() != 0. {
        log::warn!("ID3DXPatchMesh requires integral tessellation levels, received {level}");
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(level as usize + 1)
}

unsafe extern "win64" fn get_tess_size(
    this: Object,
    level: f32,
    _adaptive: u32,
    triangles: *mut u32,
    vertices: *mut u32,
) -> HRESULT {
    run(|| {
        let p = object(this)?;
        // For adaptive calls the caller supplies the maximum level, so
        // the same uniform calculation bounds the resulting mesh.
        let [nf, nv] = p.desc.tess_size(segments(level)?)?;
        check(triangles, 1, true)?;
        check(vertices, 1, true)?;
        if (triangles as usize).abs_diff(vertices as usize) < 4 {
            return Err(D3DERR_INVALIDCALL);
        }
        triangles.write_unaligned(nf as u32);
        vertices.write_unaligned(nv as u32);
        Ok(())
    })
}
crate::win64_bridge!(fn get_tess_size(Object, f32, u32, *mut u32, *mut u32) -> HRESULT);

struct Snapshot {
    desc: Description,
    vertices: Vec<u8>,
    indices: Vec<u8>,
    attributes: Vec<u32>,
    neighbors: Option<Arc<Vec<u32>>>,
    displacement: Displacement,
}

impl Operation<'_> {
    unsafe fn read(&self) -> Hr<Snapshot> {
        let mesh = self.0;
        let desc = mesh.desc;
        let (buffers, attributes, neighbors, displacement) = {
            let s = mesh.data();
            (
                s.buffers.clone(),
                copy(&s.attributes)?,
                s.neighbors.clone(),
                s.displacement.clone(),
            )
        };
        let indices = buffers[1].read_bytes(desc.bytes[1])?;
        if indices
            .chunks_exact(2)
            .any(|v| u16::from_le_bytes([v[0], v[1]]) as usize >= desc.points)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let vertices = buffers[0].read_bytes(desc.bytes[0])?;
        Ok(Snapshot {
            desc,
            vertices,
            indices,
            attributes,
            neighbors,
            displacement,
        })
    }
}

impl Snapshot {
    fn index(&self, patch: usize, slot: usize) -> u32 {
        let p = (patch * self.desc.controls + slot) * 2;
        u16::from_le_bytes([self.indices[p], self.indices[p + 1]]) as u32
    }
    fn vertex(&self, index: u32) -> &[u8] {
        let stride = self.desc.layout.stride;
        &self.vertices[index as usize * stride..(index as usize + 1) * stride]
    }
    fn corners(&self, patch: usize) -> [u32; 4] {
        let mut result = [0; 4];
        for (dst, &i) in result.iter_mut().zip(self.desc.corners()) {
            *dst = self.index(patch, i);
        }
        result
    }

    fn adjacency(&self, tolerance: f32) -> Hr<Vec<u32>> {
        // Pair the exterior edges of a quad through its two control
        // triangles. The inserted diagonal is private to that patch.
        let rectangle = self.desc.info[0] == RECT;
        let mut positions = reserve(self.desc.points)?;
        let position = self.desc.field(0)?;
        for vertex in self.vertices.chunks_exact(self.desc.layout.stride) {
            let [x, y, z, _] = read(position, vertex)?;
            positions.push(D3DXVECTOR3 {
                x: x as f32,
                y: y as f32,
                z: z as f32,
            });
        }
        let mut faces = reserve(self.desc.count * if rectangle { 2 } else { 1 })?;
        for i in 0..self.desc.count {
            let [a, b, c, d] = self.corners(i);
            faces.push([a, b, c]);
            if rectangle {
                faces.push([a, c, d]);
            }
        }
        let joined = adjacency::adjacency(&positions, &faces, tolerance)?;
        if !rectangle {
            return Ok(joined);
        }
        let mut result = reserve(self.desc.count * 4)?;
        for (i, links) in joined.chunks_exact(6).enumerate() {
            for slot in [0, 1, 4, 5] {
                let other = links[slot];
                result.push(if other == BOUNDARY || other / 2 == i as u32 {
                    BOUNDARY
                } else {
                    other / 2
                });
            }
        }
        Ok(result)
    }

    // Both endpoints can be split at a normal or texture seam. Match
    // opposing directions before supplying a second tangent plane.
    fn creases(&self, patch: usize) -> Hr<[Option<[Positions; 2]>; 3]> {
        let mut result = [None; 3];
        let Some(links) = self.neighbors.as_deref() else {
            return Ok(result);
        };
        if self.desc.info[0] != NPATCH {
            return Ok(result);
        }
        let normal = self.desc.field(3)?;
        let get = |i: u32| -> Hr<Positions> {
            let [x, y, z, _] = read(normal, self.vertex(i))?;
            let len = (x * x + y * y + z * z).sqrt();
            if len == 0. {
                return Err(D3DERR_INVALIDCALL);
            }
            Ok([x / len, y / len, z / len])
        };
        for edge in 0..3 {
            let other = links[patch * 3 + edge];
            if other == BOUNDARY {
                continue;
            }
            let index = other as usize;
            let reverse = links[index * 3..index * 3 + 3]
                .iter()
                .position(|&f| f == patch as u32)
                .ok_or(D3DERR_INVALIDCALL)?;
            let a = self.index(index, (reverse + 1) % 3);
            let b = self.index(index, reverse);
            if a != self.index(patch, edge) || b != self.index(patch, (edge + 1) % 3) {
                result[edge] = Some([get(a)?, get(b)?]);
            }
        }
        Ok(result)
    }
}

unsafe extern "win64" fn generate_adjacency(this: Object, tolerance: f32) -> HRESULT {
    run(|| {
        if !tolerance.is_finite() || tolerance < 0. {
            return Err(D3DERR_INVALIDCALL);
        }
        let mesh = object(this)?;
        let operation = mesh.begin()?;
        let snapshot = operation.read()?;
        let links = snapshot.adjacency(tolerance)?;
        mesh.data().neighbors = Some(Arc::new(links));
        Ok(())
    })
}
crate::win64_bridge!(fn generate_adjacency(Object,f32)->HRESULT);

unsafe extern "win64" fn clone_mesh(
    this: Object,
    options: u32,
    decl: *const Element,
    out: *mut Object,
) -> HRESULT {
    run(|| {
        reset(out)?;
        let mesh = object(this)?;
        let old = mesh.desc;
        let desc = Description::new(old.info, old.count as u32, old.points as u32, decl)?;
        let operation = mesh.begin()?;
        let input = operation.read()?;
        let vertices = convert_vertices(
            input.vertices,
            desc.points as u32,
            &old.layout,
            &desc.layout,
        )?;
        let result = PatchMesh::create(desc, options, Interface::retain(mesh.device.ptr())?)?;
        result.fill(&vertices, &input.indices, input.attributes)?;
        {
            let mut data = result.data();
            data.neighbors = input.neighbors;
            data.displacement = input.displacement;
        }
        publish(result, out)
    })
}

unsafe extern "win64" fn optimize(this: Object, flags: u32) -> HRESULT {
    run(|| {
        if flags != 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let mesh = object(this)?;
        let operation = mesh.begin()?;
        let input = operation.read()?;
        let adjacency = match &input.neighbors {
            Some(n) => n.clone(),
            None => Arc::new(input.adjacency(0.)?),
        };
        // Group by material, then traverse connected patches in that
        // group to improve reuse of their shared control vertices.
        let n = mesh.desc.count;
        let edges = mesh.desc.corners().len();
        let mut roots = reserve(n)?;
        roots.extend(0..n);
        roots.sort_unstable_by_key(|&i| (input.attributes[i], i));
        let mut order = reserve(n)?;
        let mut mapping = reserve(n)?;
        mapping.resize(n, BOUNDARY);
        for root in roots {
            if mapping[root] != BOUNDARY {
                continue;
            }
            let mut cursor = order.len();
            mapping[root] = cursor as u32;
            order.push(root);
            while cursor < order.len() {
                let patch = order[cursor];
                cursor += 1;
                for &other in &adjacency[patch * edges..(patch + 1) * edges] {
                    let i = other as usize;
                    if other != BOUNDARY
                        && mapping[i] == BOUNDARY
                        && input.attributes[i] == input.attributes[root]
                    {
                        mapping[i] = order.len() as u32;
                        order.push(i);
                    }
                }
            }
        }
        let mut attrs = reserve(n)?;
        let mut indices = reserve(input.indices.len())?;
        let mut links = reserve(adjacency.len())?;
        let stride = 2 * mesh.desc.controls;
        for &old in &order {
            attrs.push(input.attributes[old]);
            indices.extend_from_slice(&input.indices[old * stride..(old + 1) * stride]);
            for &id in &adjacency[old * edges..(old + 1) * edges] {
                links.push(if id == BOUNDARY {
                    BOUNDARY
                } else {
                    mapping[id as usize]
                });
            }
        }
        // Stage a replacement, so a failed resource creation or lock
        // cannot reorder only the indices or only the attribute buffer.
        let replacement = mesh
            .device
            .create_buffer(true, indices.len(), mesh.options, 0)?;
        replacement.fill(&indices)?;
        let old = {
            let mut data = mesh.data();
            data.attributes = attrs;
            data.neighbors = Some(Arc::new(links));
            std::mem::replace(&mut data.buffers[1], Arc::new(replacement))
        };
        drop(old);
        Ok(())
    })
}

unsafe extern "win64" fn set_displace(
    this: Object,
    texture: Object,
    min: u32,
    mag: u32,
    mip: u32,
    wrap: u32,
    bias: u32,
) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        if !matches!(min, 1..=8)
            || !matches!(mag, 1..=8)
            || !matches!(mip, 0..=2)
            || !matches!(wrap, 1..=5)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let texture = if texture.is_null() {
            None
        } else {
            if mesh.desc.info[0] != NPATCH || filter::kind(texture)? != Kind::Texture {
                return Err(D3DERR_INVALIDCALL);
            }
            Some(Arc::new(Interface::retain(texture)?))
        };
        let old = {
            let mut data = mesh.data();
            if data.busy {
                return Err(D3DERR_INVALIDCALL);
            }
            std::mem::replace(
                &mut data.displacement,
                Displacement {
                    texture,
                    state: [min, mag, mip, wrap, bias],
                },
            )
        };
        drop(old);
        Ok(())
    })
}
unsafe extern "win64" fn get_displace(
    this: Object,
    texture: *mut Object,
    min: *mut u32,
    mag: *mut u32,
    mip: *mut u32,
    wrap: *mut u32,
    bias: *mut u32,
) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let outputs = [min, mag, mip, wrap, bias];
        let verify = || -> Hr {
            check(texture, 1, true)?;
            for (i, &p) in outputs.iter().enumerate() {
                check(p, 1, true)?;
                if overlaps(p as usize, 4, texture as usize, size_of::<Object>())
                    || outputs[..i]
                        .iter()
                        .any(|&q| (p as usize).abs_diff(q as usize) < 4)
                {
                    return Err(D3DERR_INVALIDCALL);
                }
            }
            Ok(())
        };
        verify()?;
        let params = mesh.data().displacement.clone();
        let held = params
            .texture
            .as_ref()
            .map(|t| Interface::retain(t.ptr()))
            .transpose()?;
        verify()?;
        for (p, value) in outputs.into_iter().zip(params.state) {
            p.write_unaligned(value);
        }
        texture.write_unaligned(held.map_or(null_mut(), Interface::into_raw));
        Ok(())
    })
}

struct Map {
    pixels: Grid,
    linear: bool,
    wrap: u32,
}

impl Displacement {
    unsafe fn read(&self, decl: &Declarations, adaptive: bool) -> Hr<Option<Map>> {
        let fields = &decl.input[..decl.output.count];
        if !fields.iter().any(|e| e.method >= 5) {
            return Ok(None);
        }
        let tex = self.texture.as_ref().ok_or(D3DERR_INVALIDCALL)?;
        let [min, mag, mip, wrap, _] = self.state;
        if fields.iter().any(|e| e.method == 5)
            && (min != mag || !matches!(min, 1 | 2) || adaptive && mip != 0)
        {
            log::warn!("ID3DXPatchMesh displacement requires matching point or linear filters and no adaptive mip filtering");
            return Err(D3DERR_INVALIDCALL);
        }
        // D3DDECLMETHOD_LOOKUP produces one float in the output
        // declaration. Read the x component of the sampled texel.
        Ok(Some(Map {
            pixels: Grid::texture(tex.ptr())?,
            linear: min == 2,
            wrap,
        }))
    }
}

impl Map {
    fn address(&self, i: i64, n: usize) -> Option<usize> {
        let n = n as i64;
        let v = match self.wrap {
            1 => i.rem_euclid(n),
            2 => {
                let p = i.rem_euclid(2 * n);
                if p >= n {
                    2 * n - p - 1
                } else {
                    p
                }
            }
            3 => i.clamp(0, n - 1),
            4 if (0..n).contains(&i) => i,
            5 => {
                if i < 0 {
                    (-i - 1).min(n - 1)
                } else {
                    i.min(n - 1)
                }
            }
            _ => return None,
        };
        Some(v as usize)
    }
    fn sample(&self, index: usize, uv: Option<[f64; 2]>) -> Hr<f64> {
        let (w, h) = (self.pixels.width, self.pixels.height);
        let Some([u, v]) = uv else {
            if index >= w * h {
                return Err(D3DERR_INVALIDCALL);
            }
            return Ok(self.pixels.red(index % w, index / w) as f64);
        };
        let offset = if self.linear { 0.5 } else { 0. };
        let (x, y) = (u * w as f64 - offset, v * h as f64 - offset);
        if !x.is_finite()
            || !y.is_finite()
            || x.abs() >= i64::MAX as f64
            || y.abs() >= i64::MAX as f64
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let (ix, iy) = (x.floor() as i64, y.floor() as i64);
        let pixel = |i, j| match (self.address(i, w), self.address(j, h)) {
            (Some(s), Some(t)) => self.pixels.red(s, t) as f64,
            _ => 0.,
        };
        if !self.linear {
            return Ok(pixel(ix, iy));
        }
        let (s, t) = (x - x.floor(), y - y.floor());
        let line = |j| pixel(ix, j) * (1. - s) + pixel(ix + 1, j) * s;
        Ok(line(iy) * (1. - t) + line(iy + 1) * t)
    }
}

#[derive(Clone, Copy)]
enum Levels {
    Uniform(usize),
    Adaptive {
        transform: [f64; 4],
        min: u32,
        max: u32,
    },
}

impl Levels {
    fn maximum(self) -> usize {
        match self {
            Self::Uniform(n) => n,
            Self::Adaptive { max, .. } => max as usize + 1,
        }
    }

    fn edges(self, input: &Snapshot, patch: usize) -> Hr<[usize; 4]> {
        let Self::Adaptive {
            transform,
            min,
            max,
        } = self
        else {
            return Ok([self.maximum(); 4]);
        };
        let position = input.desc.field(0)?;
        let factor = input.desc.field(8).ok();
        if factor.is_some_and(|e| e.elem_type != 0) {
            return Err(D3DERR_INVALIDCALL);
        }
        let corners = input.corners(patch);
        let count = input.desc.corners().len();
        let mut levels = [0.; 4];
        // Direct3D 9 "Tessellation", Adaptive Tessellation / Math.
        // Derive eye-space depth and optional per-vertex TESSFACTOR,
        // then average adjacent rates before applying the edge limits.
        for i in 0..count {
            let vertex = input.vertex(corners[i]);
            let p = read(position, vertex)?;
            let z = (0..4).map(|i| p[i] * transform[i]).sum::<f64>();
            let multiplier = match factor {
                Some(e) => read(e, vertex)?[0],
                None => 1.,
            };
            if multiplier <= 0. {
                return Err(D3DERR_INVALIDCALL);
            }
            levels[i] = if z == 0. {
                f64::INFINITY
            } else {
                max as f64 * multiplier / z
            };
        }
        let mut result = [0; 4];
        for i in 0..count {
            let t = (levels[i] + levels[(i + 1) % count]) * 0.5;
            let level = if t < 0. || t > max as f64 {
                max as f64
            } else {
                t.max(min as f64)
            };
            result[i] = segments(level as f32)?;
        }
        Ok(result)
    }
}

// Parameter-space topology. Interior samples form a regular lattice.
// When edge counts differ, triangulate each boundary strip by merging
// the two chains in increasing parameter order. The outer chain then
// contains exactly the samples dictated by the shared edge's rate.
struct Domain {
    uv: Vec<[f64; 2]>,
    faces: Vec<[u32; 3]>,
}

impl Domain {
    fn new(rect: bool, edges: [usize; 4]) -> Hr<Self> {
        let count = if rect { 4 } else { 3 };
        let n = *edges[..count].iter().max().ok_or(D3DERR_INVALIDCALL)?;
        let mut result = Self {
            uv: reserve((n + 1) * (n + 1))?,
            faces: reserve(2 * n * n)?,
        };
        let regular = if rect {
            edges[0] == edges[2] && edges[1] == edges[3]
        } else {
            edges[..3] == [n; 3]
        };
        if regular {
            result.interior(rect, edges[0], edges[1], 0);
            return Ok(result);
        }
        let sides = if rect {
            [[0., 0.], [1., 0.], [1., 1.], [0., 1.]]
        } else {
            [[0., 0.], [1., 0.], [0., 1.], [0., 0.]]
        };
        let mut first = [0usize; 4];
        for e in 0..count {
            first[e] = result.uv.len();
            let (a, b) = (sides[e], sides[(e + 1) % count]);
            for i in 0..edges[e] {
                let t = i as f64 / edges[e] as f64;
                result
                    .uv
                    .push(std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t));
            }
        }
        let start = result.uv.len();
        let m = n - if rect { 2 } else { 3 };
        result.interior(rect, m, m, 1);
        for e in 0..count {
            let len = edges[e];
            let outer = |i: usize| ((first[e] + i) % start) as u32;
            let inner = |i: usize| {
                let index = if rect {
                    match e {
                        0 => i,
                        1 => i * (m + 1) + m,
                        2 => m * (m + 1) + m - i,
                        _ => (m - i) * (m + 1),
                    }
                } else {
                    match e {
                        0 => point(i, 0),
                        1 => point(m, i),
                        _ => point(m - i, m - i),
                    }
                };
                (start + index) as u32
            };
            let (mut i, mut j) = (0, 0);
            while i < len || j < m {
                if j == m || i < len && (i + 1) * m <= (j + 1) * len {
                    result.faces.push([outer(i), outer(i + 1), inner(j)]);
                    i += 1;
                } else {
                    result.faces.push([outer(i), inner(j + 1), inner(j)]);
                    j += 1;
                }
            }
        }
        Ok(result)
    }

    fn interior(&mut self, rect: bool, u: usize, v: usize, border: usize) {
        let first = self.uv.len() as u32;
        if rect {
            for y in 0..=v {
                for x in 0..=u {
                    self.uv.push([
                        (x + border) as f64 / (u + 2 * border) as f64,
                        (y + border) as f64 / (v + 2 * border) as f64,
                    ]);
                    if x < u && y < v {
                        let a = first + (y * (u + 1) + x) as u32;
                        let b = a + u as u32 + 1;
                        self.faces.push([a, a + 1, b]);
                        self.faces.push([a + 1, b + 1, b]);
                    }
                }
            }
        } else {
            let n = (u + 3 * border) as f64;
            for r in 0..=u {
                for c in 0..=r {
                    self.uv
                        .push([(r - c + border) as f64 / n, (c + border) as f64 / n]);
                }
            }
            triangles(u, |i| first + i as u32, |t, _, _, _| self.faces.push(t));
        }
    }
}

unsafe fn write_mesh(target: Mesh, vertices: &[u8], indices: &[u8], attributes: &[u32]) -> Hr {
    target.with_buffer(BASE_LOCK_VERTEX, 0, |v| {
        target.with_buffer(BASE_LOCK_INDEX, 0, |i| {
            target.with_buffer(24, 0, |a| {
                let outputs = [
                    (v, vertices.len()),
                    (i, indices.len()),
                    (a, std::mem::size_of_val(attributes)),
                ];
                for (slot, &(p, size)) in outputs.iter().enumerate() {
                    check(p, size, true)?;
                    if outputs[..slot]
                        .iter()
                        .any(|&(q, n)| overlaps(p as usize, size, q as usize, n))
                    {
                        return Err(D3DERR_INVALIDCALL);
                    }
                }
                std::ptr::copy(vertices.as_ptr(), v, vertices.len());
                std::ptr::copy(indices.as_ptr(), i, indices.len());
                for (k, &id) in attributes.iter().enumerate() {
                    a.cast::<u32>().add(k).write_unaligned(id);
                }
                Ok(())
            })
        })
    })
}

impl PatchMesh {
    unsafe fn tessellate(&self, levels: Levels, target: Mesh) -> Hr {
        let operation = self.begin()?;
        let desc = self.desc;
        let [max_faces, max_points] = desc.tess_size(levels.maximum())?;
        let stride = desc.decl.output.stride;
        let adaptive = matches!(levels, Levels::Adaptive { .. });
        let face_capacity = target.get(4)? as usize;
        let vertex_capacity = target.get(5)? as usize;
        let options = target.get(9)?;
        if !adaptive && (face_capacity < max_faces || vertex_capacity < max_points)
            || target.get(8)? as usize != stride
            || target.declaration(false)? != desc.decl.output.elements
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let vertex_bytes = extent(max_points.min(vertex_capacity), stride)?;
        let face_limit = max_faces.min(face_capacity);
        extent(face_limit, size_of::<[u32; 3]>())?;
        let input = operation.read()?;
        let displacement = input.displacement.read(&desc.decl, adaptive)?;
        let mut vertices = reserve(vertex_bytes)?;
        let mut faces = reserve(face_limit)?;
        let mut attributes = reserve(face_limit)?;
        let mut controls = reserve(desc.controls * desc.layout.stride)?;
        let mut cached = None;
        for patch in 0..desc.count {
            controls.clear();
            for i in 0..desc.controls {
                controls.extend_from_slice(input.vertex(input.index(patch, i)));
            }
            let sampler = Sampler::new(
                desc.info,
                &desc.decl,
                &desc.layout,
                &controls,
                input.creases(patch)?,
            )?;
            let edges = levels.edges(&input, patch)?;
            if !matches!(&cached,Some((key,_)) if *key==edges) {
                cached = Some((edges, Domain::new(desc.info[0] == RECT, edges)?));
            }
            let domain = &cached.as_ref().ok_or(D3DERR_INVALIDCALL)?.1;
            if vertices.len() + domain.uv.len() * stride > vertex_bytes
                || faces.len() + domain.faces.len() > face_limit
            {
                return Err(D3DERR_INVALIDCALL);
            }
            let base = (vertices.len() / stride) as u32;
            for &uv in &domain.uv {
                let offset = vertices.len();
                vertices.resize(offset + stride, 0);
                sampler.sample(uv, &mut vertices[offset..], |uv| {
                    displacement
                        .as_ref()
                        .ok_or(D3DERR_INVALIDCALL)?
                        .sample(offset / stride, uv)
                })?;
            }
            for &face in &domain.faces {
                faces.push(face.map(|index| base + index));
                attributes.push(input.attributes[patch]);
            }
        }
        // Adaptive GetTessSize gives the maximum allocation, and the
        // destination mesh has a fixed triangle count. Collapse any unused
        // triangles in that range instead of leaving stale drawable indices.
        if adaptive && faces.len() < face_limit {
            let last = faces.last().ok_or(D3DERR_INVALIDCALL)?[2];
            faces.resize(face_limit, [last; 3]);
            attributes.resize(face_limit, *attributes.last().ok_or(D3DERR_INVALIDCALL)?);
        }
        let indices = index_bytes(&faces, options)?;
        write_mesh(target, &vertices, &indices, &attributes)
    }
}

unsafe extern "win64" fn tessellate(this: Object, level: f32, out: Object) -> HRESULT {
    run(|| object(this)?.tessellate(Levels::Uniform(segments(level)?), Mesh(out)))
}
crate::win64_bridge!(fn tessellate(Object,f32,Object)->HRESULT);

unsafe extern "win64" fn adaptive(
    this: Object,
    transform: *const [f32; 4],
    max: u32,
    min: u32,
    out: Object,
) -> HRESULT {
    run(|| {
        if min == 0 || min > max || max > 32 {
            return Err(D3DERR_INVALIDCALL);
        }
        check(transform, 1, false)?;
        let t = transform.read_unaligned();
        if t.iter().any(|x| !x.is_finite()) {
            return Err(D3DERR_INVALIDCALL);
        }
        object(this)?.tessellate(
            Levels::Adaptive {
                transform: t.map(f64::from),
                min,
                max,
            },
            Mesh(out),
        )
    })
}

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID, "ID3DXPatchMesh");
        [
            query as *const () as usize,
            retain as *const () as usize,
            release as *const () as usize,
            num_patches as *const () as usize,
            num_vertices as *const () as usize,
            get_declaration as *const () as usize,
            control_count as *const () as usize,
            options as *const () as usize,
            get_device as *const () as usize,
            get_info as *const () as usize,
            get_buffer::<0> as *const () as usize,
            get_buffer::<1> as *const () as usize,
            lock::<0> as *const () as usize,
            unlock::<0> as *const () as usize,
            lock::<1> as *const () as usize,
            unlock::<1> as *const () as usize,
            lock::<2> as *const () as usize,
            unlock::<2> as *const () as usize,
            crate::bridge_entry!(get_tess_size) as usize,
            crate::bridge_entry!(generate_adjacency) as usize,
            clone_mesh as *const () as usize,
            optimize as *const () as usize,
            set_displace as *const () as usize,
            get_displace as *const () as usize,
            crate::bridge_entry!(tessellate) as usize,
            adaptive as *const () as usize,
        ]
    })
}

// Private construction path for a completely parsed X-file patch mesh.
// Unlike D3DXCreatePatchMesh (reserved Options), the X loader accepts
// D3DXMESH buffer placement and usage flags from the caller.
pub(super) unsafe fn imported(
    info: Info,
    layout: &Layout,
    vertices: &[u8],
    indices: &[u8],
    attributes: Vec<u32>,
    options: u32,
    device: Object,
) -> Hr<Interface> {
    if layout.stride == 0 || vertices.len() % layout.stride != 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    let points = u32::try_from(vertices.len() / layout.stride).map_err(|_| E_OUTOFMEMORY)?;
    let count = u32::try_from(attributes.len()).map_err(|_| E_OUTOFMEMORY)?;
    let desc = Description::new(info, count, points, layout.elements.as_ptr())?;
    if desc.bytes != [vertices.len(), indices.len()] {
        return Err(D3DERR_INVALIDCALL);
    }
    let mesh = PatchMesh::create(desc, options, Interface::retain(device)?)?;
    mesh.fill(vertices, indices, attributes)?;
    let mut raw = null_mut();
    publish(mesh, &mut raw)?;
    Interface::adopt(raw)
}

pub unsafe extern "win64" fn D3DXCreatePatchMesh(
    info: *const u32,
    patches: u32,
    vertices: u32,
    options: u32,
    decl: *const Element,
    device: Object,
    out: *mut Object,
) -> HRESULT {
    run(|| {
        reset(out)?;
        if options != 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        check(info, 3, false)?;
        let desc = Description::new(
            info.cast::<Info>().read_unaligned(),
            patches,
            vertices,
            decl,
        )?;
        let mesh = PatchMesh::create(desc, SYSTEM_MEMORY, Interface::retain(device)?)?;
        publish(mesh, out)
    })
}

pub unsafe extern "win64" fn D3DXCreateNPatchMesh(source: Object, out: *mut Object) -> HRESULT {
    run(|| {
        reset(out)?;
        let input = Mesh(source);
        let geometry = Geometry::read(input)?;
        let nv = geometry.vertices.len() / geometry.layout.stride;
        let desc = Description::new(
            [NPATCH, 3, 0],
            geometry.faces.len() as u32,
            nv as u32,
            geometry.layout.elements.as_ptr(),
        )?;
        let index = index_bytes(&geometry.faces, 0)?;
        let mesh = PatchMesh::create(desc, SYSTEM_MEMORY, device(input)?)?;
        mesh.fill(&geometry.vertices, &index, geometry.attributes)?;
        publish(mesh, out)
    })
}

#[cfg(test)]
mod tests {
    use super::super::mesh_cpu::D3DXValidPatchMesh;
    use super::super::mesh_object::tests::TestDevice;
    use super::*;
    use crate::com::com_call_slot_raw;
    use crate::misc::d3d9::{D3DLOCKED_RECT, D3DRTYPE_TEXTURE, D3DSURFACE_DESC};
    use crate::types::E_FAIL;
    use std::ptr::null;

    #[test]
    fn registry_factory_exports() {
        for version in 24..=43 {
            let dll = format!("d3dx9_{version}.dll");
            for (name, entry) in [
                ("D3DXCreatePatchMesh", D3DXCreatePatchMesh as *const ()),
                ("D3DXCreateNPatchMesh", D3DXCreateNPatchMesh as *const ()),
            ] {
                assert_eq!(crate::lookup(&dll, name), Some(entry), "{dll}!{name}");
            }
        }
    }

    fn bytes<const N: usize>(values: &[[f32; N]]) -> Vec<u8> {
        values
            .iter()
            .flatten()
            .flat_map(|x| x.to_le_bytes())
            .collect()
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 2e-6, "{a} != {b}");
    }

    unsafe fn source(device: &mut TestDevice) -> Interface {
        let layout = Layout::from_fvf(0x112).unwrap();
        Geometry {
            layout,
            vertices: bytes(&[
                [0., 0., 0., 0., 0., 1., 0., 0.],
                [1., 0., 0., 0., 0., 1., 1., 0.],
                [0., 1., 0., 0., 0., 1., 0., 1.],
                [1., 1., 0., 0., 0., 1., 1., 1.],
            ]),
            faces: vec![[0, 1, 2], [1, 3, 2]],
            attributes: vec![11, 5],
            options: SYSTEM_MEMORY,
        }
        .create(device.ptr(), SYSTEM_MEMORY)
        .unwrap()
    }

    unsafe fn destination(
        device: &mut TestDevice,
        layout: Layout,
        nf: usize,
        nv: usize,
    ) -> Interface {
        Geometry {
            layout,
            vertices: vec![0xa5; layout.stride * nv],
            faces: vec![[0, 1, 2]; nf],
            attributes: vec![99; nf],
            options: SYSTEM_MEMORY,
        }
        .create(device.ptr(), SYSTEM_MEMORY)
        .unwrap()
    }

    unsafe fn form(device: &mut TestDevice, info: Info, decl: &[Element], n: u32) -> Interface {
        let mut args = [0u8; 22];
        let data = args.as_mut_ptr().add(1).cast::<Info>();
        let out = args.as_mut_ptr().add(13).cast::<Object>();
        data.write_unaligned(info);
        assert_eq!(
            D3DXCreatePatchMesh(data.cast(), 1, n, 0, decl.as_ptr(), device.ptr(), out),
            S_OK
        );
        assert_eq!((args[0], args[21]), (0, 0));
        Interface::adopt(out.read_unaligned()).unwrap()
    }

    unsafe fn put(mesh: Object, slot: usize, bytes: &[u8]) {
        Mesh(mesh)
            .with_buffer(slot, 0, |ptr| {
                check(ptr, bytes.len(), true)?;
                std::ptr::copy(bytes.as_ptr(), ptr, bytes.len());
                Ok(())
            })
            .unwrap();
    }

    unsafe fn size_through_bridge(mesh: Object, n: f32, adaptive: u32) -> (u32, u32) {
        let mut values = [0x55u8; 10];
        let nf = values.as_mut_ptr().add(1).cast::<u32>();
        let nv = nf.add(1);
        #[cfg(target_arch = "aarch64")]
        let hr = get_tess_size::bridge(
            mesh as u64,
            99,
            adaptive as u64,
            nf as u64,
            nv as u64,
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
            9.,
            f64::from_bits(0xfedc_ba98_0000_0000 | n.to_bits() as u64),
            8.,
            7.,
        );
        #[cfg(not(target_arch = "aarch64"))]
        let hr = get_tess_size(mesh, n, adaptive, nf, nv);
        assert_eq!(hr, S_OK);
        assert_eq!((values[0], values[9]), (0x55, 0x55));
        (nf.read_unaligned(), nv.read_unaligned())
    }

    #[test]
    fn factories_return_owned_16_bit_controls_and_pin_buffer_locks() {
        unsafe {
            let mut device = TestDevice::new();
            let input = source(&mut device);
            let mut patch = null_mut();
            assert_eq!(D3DXCreateNPatchMesh(input.ptr(), &mut patch), S_OK);
            drop(input);
            assert_eq!((device.refs(), device.live.get()), (2, 2));
            let mut out = null_mut();
            assert_eq!(query(patch, &IID, &mut out), S_OK);
            assert_eq!(out, patch);
            assert_eq!(release(out), 1);
            assert_eq!(query(patch, &IID_IUnknown, &mut out), S_OK);
            assert_eq!(release(out), 1);
            assert_eq!(
                query(
                    patch,
                    &guid("11111111-1111-1111-1111-111111111111"),
                    &mut out
                ),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            let m = Mesh(patch);
            assert_eq!(m.get(3).unwrap(), 2);
            assert_eq!(m.get(4).unwrap(), 4);
            assert_eq!(m.get(6).unwrap(), 3);
            assert_eq!(m.get(7).unwrap(), NPATCH);
            let mut info = [0u32; 3];
            m.request(9, info.as_mut_ptr() as u64, 0).unwrap();
            assert_eq!(info, [NPATCH, 3, 0]);
            assert_eq!(
                m.declaration(true).unwrap(),
                Layout::from_fvf(0x112).unwrap().elements
            );
            for slot in [8, 10, 11] {
                m.request(slot, addr_of_mut!(out) as u64, 0).unwrap();
                let held = Interface::adopt(out).unwrap();
                if slot == 8 {
                    assert_eq!(held.ptr(), device.ptr());
                }
            }
            let (mut bad_v, mut bad_p) = (u32::MAX, u32::MAX);
            assert_eq!(
                D3DXValidPatchMesh(patch, &mut bad_v, &mut bad_p, null_mut()),
                S_OK
            );
            assert_eq!((bad_v, bad_p), (0, 0));
            let mut raw = null_mut();
            assert_eq!(lock::<1>(patch, READONLY, &mut raw), S_OK);
            assert_eq!(raw.cast::<[u16; 6]>().read_unaligned(), [0, 1, 2, 1, 3, 2]);
            assert_eq!(lock::<1>(patch, 0, &mut out), D3DERR_INVALIDCALL);
            assert!(out.is_null());
            assert_eq!(generate_adjacency(patch, 0.), D3DERR_INVALIDCALL);
            assert_eq!(unlock::<1>(patch), S_OK);
            assert_eq!(unlock::<1>(patch), D3DERR_INVALIDCALL);
            assert_eq!(lock::<0>(patch, 0x1000, &mut raw), D3DERR_INVALIDCALL);
            assert_eq!(lock::<0>(patch, 0x2010, &mut raw), D3DERR_INVALIDCALL);
            put(patch, 14, &[0xff, 0xff]);
            assert_eq!(
                D3DXValidPatchMesh(patch, &mut bad_v, &mut bad_p, null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!((bad_v, bad_p), (1, 1));
            assert_eq!(generate_adjacency(patch, 0.), D3DERR_INVALIDCALL);
            assert_eq!(release(patch), 0);
            assert_eq!(num_patches(patch), 0);
            assert_eq!(release(patch), 0);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn clone_converts_vertices_and_optimization_commits_attribute_order_after_allocation() {
        unsafe {
            let mut device = TestDevice::new();
            let input = source(&mut device);
            let mut out = null_mut();
            assert_eq!(D3DXCreateNPatchMesh(input.ptr(), &mut out), S_OK);
            let owner = Interface::adopt(out).unwrap();
            let patch = owner.ptr();
            #[cfg(target_arch = "aarch64")]
            let hr = generate_adjacency::bridge(
                patch as u64,
                99,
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
                2.,
                0.,
                3.,
                4.,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let hr = generate_adjacency(patch, 0.);
            assert_eq!(hr, S_OK);
            let data = object(patch).unwrap();
            assert_eq!(
                **data.data().neighbors.as_ref().unwrap(),
                [BOUNDARY, 1, BOUNDARY, BOUNDARY, BOUNDARY, 0]
            );
            let layout = Layout::from_fvf(0x152).unwrap(); // add packed diffuse color
            assert_eq!(
                clone_mesh(patch, 0x220, layout.elements.as_ptr(), &mut out),
                S_OK
            );
            let clone = Interface::adopt(out).unwrap();
            let obj = object(clone.ptr()).unwrap();
            let before = obj.begin().unwrap().read().unwrap();
            assert_eq!(before.attributes, [11, 5]);
            assert_eq!(before.neighbors, data.data().neighbors);
            for vertex in before.vertices.chunks_exact(layout.stride) {
                assert_eq!(&vertex[24..28], &[0; 4]);
                assert_eq!(&vertex[..8], &vertex[28..36]);
            }
            device.fail.set(27);
            assert_eq!(optimize(clone.ptr(), 0), E_FAIL);
            device.fail.set(0);
            assert_eq!(obj.begin().unwrap().read().unwrap().indices, before.indices);
            assert_eq!(optimize(clone.ptr(), 0), S_OK);
            let after = obj.begin().unwrap().read().unwrap();
            assert_eq!(after.attributes, [5, 11]);
            assert_eq!(after.corners(0), [1, 3, 2, 0]);
            assert_eq!(after.corners(1), [0, 1, 2, 0]);
            assert_eq!(
                **after.neighbors.as_ref().unwrap(),
                [BOUNDARY, BOUNDARY, 1, BOUNDARY, 0, BOUNDARY]
            );
            assert_eq!(data.begin().unwrap().read().unwrap().attributes, [11, 5]);
            drop((obj, data, owner, input, clone));
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn uniform_pn_tessellation_emits_position_normal_uv_and_materials() {
        unsafe {
            let mut device = TestDevice::new();
            let input = source(&mut device);
            let mut patch = null_mut();
            assert_eq!(D3DXCreateNPatchMesh(input.ptr(), &mut patch), S_OK);
            assert_eq!(size_through_bridge(patch, 1., 0), (8, 12));
            let target = destination(&mut device, Layout::from_fvf(0x112).unwrap(), 8, 12);
            #[cfg(target_arch = "aarch64")]
            let hr = tessellate::bridge(
                patch as u64,
                0,
                target.ptr() as u64,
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
                9.,
                f64::from_bits(1f32.to_bits() as u64),
                7.,
                6.,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let hr = tessellate(patch, 1., target.ptr());
            assert_eq!(hr, S_OK);
            let result = Geometry::read(Mesh(target.ptr())).unwrap();
            assert_eq!(result.attributes, [11, 11, 11, 11, 5, 5, 5, 5]);
            for v in result.vertices.chunks_exact(32) {
                assert_eq!(&v[..8], &v[24..32]);
                assert_eq!(
                    read(result.layout.elements[1], v).unwrap(),
                    [0., 0., 1., 1.]
                );
            }
            assert_eq!(
                result.faces,
                [
                    [0, 1, 2],
                    [1, 3, 4],
                    [1, 4, 2],
                    [2, 4, 5],
                    [6, 7, 8],
                    [7, 9, 10],
                    [7, 10, 8],
                    [8, 10, 11]
                ]
            );
            assert_eq!(release(patch), 0);
            drop((target, input));
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn rt_quadratic_supports_shared_input_offsets_and_generated_uv() {
        unsafe {
            let mut device = TestDevice::new();
            let position = Element {
                elem_type: 2,
                ..Default::default()
            };
            let decl = [
                position,
                Element {
                    usage: 3,
                    method: 3,
                    ..position
                },
                Element {
                    usage: 5,
                    method: 4,
                    elem_type: 17,
                    ..position
                },
                END,
            ];
            for kind in [RECT, TRI] {
                let square = kind == RECT;
                let n = if square { 9 } else { 6 };
                let patch = form(&mut device, [kind, 2, 0], &decl, n);
                let mut points = Vec::new();
                for r in 0..=2 {
                    for c in 0..=if square { 2 } else { r } {
                        let (x, y) = if square { (c, r) } else { (r - c, c) };
                        points.push([x as f32 / 2., y as f32 / 2., 1.]);
                    }
                }
                put(patch.ptr(), 12, &bytes(&points));
                put(
                    patch.ptr(),
                    14,
                    &(0..n as u16).flat_map(u16::to_le_bytes).collect::<Vec<_>>(),
                );
                put(patch.ptr(), 16, &13u32.to_le_bytes());
                let (nf, nv) = size_through_bridge(patch.ptr(), 1., 0);
                assert_eq!((nf, nv), if square { (8, 9) } else { (4, 6) });
                let target = destination(
                    &mut device,
                    Layout::from_fvf(0x112).unwrap(),
                    nf as usize,
                    nv as usize,
                );
                assert_eq!(tessellate(patch.ptr(), 1., target.ptr()), S_OK);
                let result = Geometry::read(Mesh(target.ptr())).unwrap();
                assert_eq!(result.attributes, vec![13; nf as usize]);
                for v in result.vertices.chunks_exact(32) {
                    let [x, y, z, _] = read(result.layout.elements[0], v).unwrap();
                    close(z, 1.);
                    assert_eq!(
                        read(result.layout.elements[1], v).unwrap(),
                        [0., 0., 1., 1.]
                    );
                    assert_eq!(read(result.layout.elements[2], v).unwrap(), [x, y, 0., 1.]);
                }
            }
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn irregular_domains_have_no_holes_or_reversed_triangles() {
        for rect in [false, true] {
            let count = if rect { 4 } else { 3 };
            for mut packed in 0..4usize.pow(count) {
                let mut rates = [0; 4];
                for r in &mut rates[..count as usize] {
                    *r = [2, 3, 5, 7][packed % 4];
                    packed /= 4;
                }
                let domain = Domain::new(rect, rates).unwrap();
                let mut area = 0.;
                let mut open = std::collections::HashSet::new();
                for &face in &domain.faces {
                    let [a, b, c] = face.map(|i| domain.uv[i as usize]);
                    let signed = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                    assert!(signed > 0., "{rates:?}: {face:?}");
                    area += signed;
                    for i in 0..3 {
                        let (a, b) = (face[i], face[(i + 1) % 3]);
                        if !open.remove(&(b, a)) {
                            assert!(open.insert((a, b)));
                        }
                    }
                }
                close(area, if rect { 2. } else { 1. });
                assert_eq!(open.len(), rates.iter().sum::<usize>());
                let mut actual = [0usize; 4];
                for (a, b) in open {
                    let a = domain.uv[a as usize];
                    let b = domain.uv[b as usize];
                    let side = if a[1] == 0. && b[1] == 0. {
                        0
                    } else if a[0] == 0. && b[0] == 0. {
                        count as usize - 1
                    } else if !rect {
                        close(a[0] + a[1], 1.);
                        close(b[0] + b[1], 1.);
                        1
                    } else if a[0] == 1. && b[0] == 1. {
                        1
                    } else {
                        close(a[1], 1.);
                        close(b[1], 1.);
                        2
                    };
                    actual[side] += 1;
                }
                assert_eq!(actual, rates);
            }
        }
    }

    #[test]
    fn adaptive_depth_changes_edge_counts_and_removes_stale_drawable_faces() {
        unsafe {
            let mut device = TestDevice::new();
            let src = source(&mut device);
            Mesh(src.ptr())
                .with_buffer(BASE_LOCK_VERTEX, 0, |p| {
                    for i in 0..4 {
                        p.add(i * 32 + 8).cast::<f32>().write_unaligned(if i == 0 {
                            1.
                        } else {
                            3.
                        });
                    }
                    Ok(())
                })
                .unwrap();
            let mut patch = null_mut();
            assert_eq!(D3DXCreateNPatchMesh(src.ptr(), &mut patch), S_OK);
            assert_eq!(size_through_bridge(patch, 3., 1), (32, 30));
            let target = destination(&mut device, Layout::from_fvf(0x112).unwrap(), 32, 30);
            let mut raw = [0x55u8; 18];
            let trans = raw.as_mut_ptr().add(1).cast::<[f32; 4]>();
            trans.write_unaligned([0., 0., 1., 0.]);
            assert_eq!(adaptive(patch, trans, 3, 1, target.ptr()), S_OK);
            let result = Geometry::read(Mesh(target.ptr())).unwrap();
            assert_eq!(result.attributes[..8], [11; 8]);
            assert_eq!(result.attributes[8..], [5; 24]);
            assert!(result.faces[..12]
                .iter()
                .all(|&[a, b, c]| a != b && b != c && a != c));
            assert!(result.faces[12..].iter().all(|&[a, b, c]| a == b && b == c));
            assert_eq!((raw[0], raw[17]), (0x55, 0x55));
            assert_eq!(
                adaptive(patch, trans, 33, 1, target.ptr()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                adaptive(patch, trans, 1, 2, target.ptr()),
                D3DERR_INVALIDCALL
            );
            trans.write_unaligned([0., 0., 0., 2.]);
            assert_eq!(
                adaptive(patch, trans, 3, 1, target.ptr()),
                D3DERR_INVALIDCALL
            );
            trans.write_unaligned([0., f32::NAN, 0., 1.]);
            assert_eq!(
                adaptive(patch, trans, 3, 1, target.ptr()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(release(patch), 0);
            drop((target, src));
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[repr(C)]
    struct Texture {
        table: *const usize,
        refs: u32,
        surface: Surface,
    }

    #[repr(C)]
    struct Surface {
        table: *const usize,
        desc: D3DSURFACE_DESC,
        refs: u32,
        locked: bool,
        bytes: [u8; 26],
    }

    unsafe extern "win64" fn texture_retain(tex: *mut Texture) -> u32 {
        (*tex).refs += 1;
        (*tex).refs
    }
    unsafe extern "win64" fn texture_release(tex: *mut Texture) -> u32 {
        (*tex).refs -= 1;
        (*tex).refs
    }
    unsafe extern "win64" fn kind(_: Object) -> u32 {
        D3DRTYPE_TEXTURE
    }
    unsafe extern "win64" fn describe(
        tex: *mut Texture,
        n: u32,
        out: *mut D3DSURFACE_DESC,
    ) -> HRESULT {
        if n != 0 {
            return E_FAIL;
        }
        out.write_unaligned((*tex).surface.desc);
        S_OK
    }
    unsafe extern "win64" fn level(tex: *mut Texture, n: u32, out: *mut *mut Surface) -> HRESULT {
        if n != 0 {
            return E_FAIL;
        }
        (*tex).surface.refs += 1;
        out.write_unaligned(addr_of_mut!((*tex).surface));
        S_OK
    }
    unsafe extern "win64" fn surface_release(s: *mut Surface) -> u32 {
        (*s).refs -= 1;
        (*s).refs
    }
    unsafe extern "win64" fn surface_desc(s: *mut Surface, out: *mut D3DSURFACE_DESC) -> HRESULT {
        out.write_unaligned((*s).desc);
        S_OK
    }
    unsafe extern "win64" fn surface_lock(
        s: *mut Surface,
        out: *mut D3DLOCKED_RECT,
        rect: Object,
        flags: u32,
    ) -> HRESULT {
        if (*s).locked || !rect.is_null() || flags != READONLY {
            return E_FAIL;
        }
        (*s).locked = true;
        out.write_unaligned(D3DLOCKED_RECT {
            bits: addr_of_mut!((*s).bytes).cast::<u8>().add(1).cast(),
            pitch: 12,
        });
        S_OK
    }
    unsafe extern "win64" fn surface_unlock(s: *mut Surface) -> HRESULT {
        if !std::mem::take(&mut (*s).locked) {
            return E_FAIL;
        }
        S_OK
    }
    fn texture() -> Texture {
        static TEX: OnceLock<[usize; 19]> = OnceLock::new();
        static SURFACE: OnceLock<[usize; 15]> = OnceLock::new();
        let table = register_vtable_once(&TEX, || {
            let mut v = [0; 19];
            v[1] = texture_retain as *const () as usize;
            v[2] = texture_release as *const () as usize;
            v[10] = kind as *const () as usize;
            v[17] = describe as *const () as usize;
            v[18] = level as *const () as usize;
            v
        });
        let mut pixels = [0x55u8; 26];
        pixels[1..25].copy_from_slice(&bytes(&[[0., 0.5, 1.], [1., 0.5, 0.]]));
        Texture {
            table,
            refs: 1,
            surface: Surface {
                table: register_vtable_once(&SURFACE, || {
                    let mut v = [0; 15];
                    v[2] = surface_release as *const () as usize;
                    v[12] = surface_desc as *const () as usize;
                    v[13] = surface_lock as *const () as usize;
                    v[14] = surface_unlock as *const () as usize;
                    v
                }),
                desc: D3DSURFACE_DESC {
                    width: 3,
                    height: 2,
                    format: 114,
                    res_type: 1,
                    ..Default::default()
                },
                refs: 0,
                locked: false,
                bytes: pixels,
            },
        }
    }

    #[test]
    fn displacement_owns_a_2d_texture_and_emits_filtered_and_presampled_channels() {
        unsafe {
            let mut device = TestDevice::new();
            let mut tex = texture();
            let ptr = addr_of_mut!(tex).cast::<c_void>();
            let mut fields = Layout::from_fvf(0x112).unwrap().attributes().to_vec();
            fields.push(Element {
                offset: 24,
                elem_type: 1,
                method: 5,
                usage: 13,
                ..Default::default()
            });
            fields.push(Element {
                elem_type: 17,
                method: 6,
                usage: 13,
                usage_index: 1,
                ..Default::default()
            });
            fields.push(END);
            let patch = form(&mut device, [NPATCH, 3, 0], &fields, 3);
            let p = patch.ptr();
            put(
                p,
                12,
                &bytes(&[
                    [0., 0., 0., 0., 0., 1., 0., 0.],
                    [1., 0., 0., 0., 0., 1., 1., 0.],
                    [0., 1., 0., 0., 0., 1., 0., 1.],
                ]),
            );
            put(p, 14, &[0, 0, 1, 0, 2, 0]);
            let layout = object(p).unwrap().desc.decl.output;
            let dst = destination(&mut device, layout, 4, 6);
            assert_eq!(tessellate(p, 1., dst.ptr()), D3DERR_INVALIDCALL);
            assert_eq!(
                com_call_slot_raw(p, 22, &[ptr as u64, 2, 2, 0, 3, 0]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(tex.refs, 2);
            let mut returned = null_mut::<c_void>();
            let mut state = [u32::MAX; 5];
            let mut args = [0; 6];
            args[0] = addr_of_mut!(returned) as u64;
            for i in 0..5 {
                args[i + 1] = state.as_mut_ptr().add(i) as u64;
            }
            assert_eq!(com_call_slot_raw(p, 23, &args).unwrap() as HRESULT, S_OK);
            assert_eq!(returned, ptr);
            assert_eq!(state, [2, 2, 0, 3, 0]);
            assert_eq!(tex.refs, 3);
            drop(Interface::adopt(returned).unwrap());
            assert_eq!(tessellate(p, 1., dst.ptr()), S_OK);
            let result = Geometry::read(Mesh(dst.ptr())).unwrap();
            for (index, v) in result.vertices.chunks_exact(layout.stride).enumerate() {
                let expected = [0., 0.5, 0.5, 1., 0.5, 1.][index];
                close(read(layout.elements[3], v).unwrap()[0], expected);
                close(
                    read(layout.elements[4], v).unwrap()[0],
                    [0., 0.5, 1., 1., 0.5, 0.][index],
                );
            }
            assert_eq!((tex.surface.locked, tex.surface.refs), (false, 0));
            assert_eq!(set_displace(p, ptr, 1, 2, 0, 1, 0), S_OK);
            assert_eq!(tessellate(p, 1., dst.ptr()), D3DERR_INVALIDCALL);
            assert_eq!(set_displace(p, null_mut(), 1, 1, 0, 1, 0), S_OK);
            assert_eq!(tex.refs, 1);
            drop((dst, patch));
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }

    #[test]
    fn bad_modes_bounds_and_device_failures_do_not_publish() {
        unsafe {
            let mut device = TestDevice::new();
            let layout = Layout::from_fvf(0x112).unwrap();
            let decl = layout.elements.as_ptr();
            let mut out = 1usize as Object;
            for (info, count, points, flags, expected) in [
                ([0, 3, 0], 1, 3, 0, D3DERR_INVALIDCALL),
                ([TRI, 1, 0], 1, 3, 0, D3DERR_INVALIDCALL),
                ([TRI, 2, 1], 1, 6, 0, D3DERR_INVALIDCALL),
                ([RECT, 5, 2], 1, 36, 0, D3DERR_INVALIDCALL),
                ([TRI, 3, 0], 0, 10, 0, D3DERR_INVALIDCALL),
                ([NPATCH, 3, 0], 1, 65537, 0, D3DERR_INVALIDCALL),
                ([RECT, 5, 0], u32::MAX, 1, 0, E_OUTOFMEMORY),
                ([RECT, 2, 0], 1, 9, 1, D3DERR_INVALIDCALL),
            ] {
                assert_eq!(
                    D3DXCreatePatchMesh(
                        info.as_ptr(),
                        count,
                        points,
                        flags,
                        decl,
                        device.ptr(),
                        &mut out
                    ),
                    expected
                );
                assert!(out.is_null());
            }
            assert_eq!(
                D3DXCreatePatchMesh(null(), 1, 3, 0, decl, device.ptr(), &mut out),
                D3DERR_INVALIDCALL
            );
            for slot in [26, 27] {
                device.fail.set(slot);
                assert_eq!(
                    D3DXCreatePatchMesh(
                        [NPATCH, 3, 0].as_ptr(),
                        1,
                        3,
                        0,
                        decl,
                        device.ptr(),
                        &mut out
                    ),
                    E_FAIL
                );
                assert!(out.is_null());
                assert_eq!((device.refs(), device.live.get()), (1, 0));
            }
            device.fail.set(0);
            let mesh = form(&mut device, [NPATCH, 3, 0], &layout.elements, 3);
            let mut faces = 77;
            let mut vertices = 88;
            for level in [0., 1.5, 33., f32::INFINITY] {
                assert_eq!(
                    get_tess_size(mesh.ptr(), level, 0, &mut faces, &mut vertices),
                    D3DERR_INVALIDCALL
                );
                assert_eq!((faces, vertices), (77, 88));
            }
            assert_eq!(
                clone_mesh(mesh.ptr(), 0x111, decl, &mut out),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
            drop(mesh);
            assert_eq!((device.refs(), device.live.get()), (1, 0));
        }
    }
}
