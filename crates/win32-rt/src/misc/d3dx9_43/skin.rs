// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/skin.c (C) 2011 Dylan Smith,
// 2013 Christian Costa and include/d3dx9mesh.h (C) 2009 David Adam,
// 2010 Tony Wasserka. See LICENSE-LGPL-2.1.
//! ID3DXSkinInfo stores raw per-bone weights. Indices are validated when
//! applied to vertices, not when copied into the object. The editing methods
//! and face and vertex queries follow the Direct3D 9 ID3DXSkinInfo reference
//! <https://learn.microsoft.com/windows/win32/direct3d9/id3dxskininfo>.

mod blended;
pub use blended::D3DXCreateSkinInfoFromBlendedMesh;

use super::mesh::Layout;
use super::mesh_object::{pack, unpack};
use super::{
    checked_method, checked_range as check, frame::name_bytes, math, mesh,
    requirements::MAX_LOCKED_BYTES, D3DERR_INVALIDCALL, D3DVERTEXELEMENT9 as Element,
    D3DXMATRIX as Matrix, D3DXVECTOR3 as Vec3,
};
use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_helper, register_vtable_once, ComObj, Guid,
};
use crate::misc::d3d9::{D3DINDEXBUFFER_DESC, D3DRTYPE_INDEXBUFFER};
use crate::types::{E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::{Mutex, MutexGuard, OnceLock};

const IID_SKIN: Guid = guid("11eaa540-f9a6-4d49-ae6a-e19221f70cc4");
const FLOAT3: u8 = 2;
const POSITION: u8 = 0;
const NORMAL: u8 = 3;

type This = *mut ComObj<Mutex<Skin>>;
type Hr<T = ()> = Result<T, HRESULT>;

fn run(action: impl FnOnce() -> Hr) -> HRESULT {
    action().err().unwrap_or(S_OK)
}

fn succeeded(hr: HRESULT) -> Hr {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

// A single mesh operation must not turn an untrusted DWORD count into an
// unbounded allocation, including a remap that duplicates many vertices.
pub(in crate::misc) fn storage<T>(count: usize) -> Hr<Vec<T>> {
    if count > MAX_LOCKED_BYTES / size_of::<T>() {
        return Err(E_OUTOFMEMORY);
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(count).map_err(|_| E_OUTOFMEMORY)?;
    Ok(bytes)
}

pub(in crate::misc) fn copy<T: Copy>(items: &[T]) -> Hr<Vec<T>> {
    let mut dst = storage(items.len())?;
    dst.extend_from_slice(items);
    Ok(dst)
}

type Influence = (u32, f32);

#[derive(Default)]
struct Bone {
    name: Vec<u8>,
    // GetBoneOffsetMatrix exposes a writable address. No operation changes
    // the length or capacity of the bones array after construction.
    offset: UnsafeCell<Matrix>,
    influences: Vec<Influence>,
}

struct Skin {
    vertices: u32,
    layout: Layout,
    bones: Vec<Bone>,
    minimum: f32,
    total: usize,
}

impl Skin {
    fn new(vertices: u32, layout: Layout, count: u32) -> Hr<Self> {
        let mut bones = storage(count as usize)?;
        bones.resize_with(count as usize, Bone::default);
        Ok(Self {
            vertices,
            layout,
            bones,
            minimum: 0.0,
            total: 0,
        })
    }

    fn bone(&self, index: u32) -> Hr<&Bone> {
        self.bones.get(index as usize).ok_or(D3DERR_INVALIDCALL)
    }

    fn bone_mut(&mut self, index: u32) -> Hr<&mut Bone> {
        self.bones.get_mut(index as usize).ok_or(D3DERR_INVALIDCALL)
    }

    unsafe fn duplicate(&self) -> Hr<Self> {
        let mut bones = storage(self.bones.len())?;
        for bone in &self.bones {
            bones.push(Bone {
                name: copy(&bone.name)?,
                offset: UnsafeCell::new(bone.offset.get().read()),
                influences: copy(&bone.influences)?,
            });
        }
        Ok(Self {
            vertices: self.vertices,
            layout: self.layout,
            bones,
            minimum: self.minimum,
            total: self.total,
        })
    }

    fn publish(self, out: *mut *mut c_void) {
        let obj = ComObj::new(vtable(), Mutex::new(self));
        // The constructor and Clone validate the output before allocating.
        unsafe {
            out.write_unaligned(obj.cast());
        }
    }

    fn valid_indices(&self) -> Hr {
        if self
            .bones
            .iter()
            .flat_map(|b| &b.influences)
            .any(|&(v, _)| v >= self.vertices)
        {
            Err(D3DERR_INVALIDCALL)
        } else {
            Ok(())
        }
    }

    // Remap is indexed by the NEW vertex and contains its OLD vertex.
    // Leave all bone data intact if construction of any replacement fails.
    unsafe fn remap(&mut self, count: u32, map: *const u32) -> Hr {
        self.valid_indices()?;
        let (next, total) = remap_lists(
            self.vertices,
            count,
            map,
            self.bones.iter().map(|bone| bone.influences.as_slice()),
        )?;
        for (bone, list) in self.bones.iter_mut().zip(next) {
            bone.influences = list;
        }
        self.total = total;
        self.vertices = count;
        Ok(())
    }
}

// Both D3DX9 and D3DX10 use a new-to-old remap. A sorted inverse
// keeps dropped and duplicated indices independent of bone storage.
pub(in crate::misc) unsafe fn remap_lists<'a>(
    vertices: u32,
    count: u32,
    map: *const u32,
    bones: impl ExactSizeIterator<Item = &'a [Influence]>,
) -> Hr<(Vec<Vec<Influence>>, usize)> {
    if map.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    check(map, count as usize, false)?;
    let mut inverse = storage(count as usize)?;
    for new in 0..count {
        let old = map.add(new as usize).read_unaligned();
        if old >= vertices {
            return Err(D3DERR_INVALIDCALL);
        }
        inverse.push((old, new));
    }
    inverse.sort_unstable();
    let mut next = storage(bones.len())?;
    let mut total = 0usize;
    for influences in bones {
        let mut list = Vec::new();
        for &(old, weight) in influences {
            let first = inverse.partition_point(|&(v, _)| v < old);
            let end = inverse.partition_point(|&(v, _)| v <= old);
            total += end - first;
            if total > MAX_LOCKED_BYTES / size_of::<Influence>() {
                return Err(E_OUTOFMEMORY);
            }
            list.try_reserve(end - first).map_err(|_| E_OUTOFMEMORY)?;
            list.extend(inverse[first..end].iter().map(|&(_, new)| (new, weight)));
        }
        next.push(list);
    }
    Ok((next, total))
}

unsafe fn state<'a>(this: This) -> Hr<MutexGuard<'a, Skin>> {
    if !this.is_aligned() {
        return Err(D3DERR_INVALIDCALL);
    }
    check(this, 1, false)?;
    let obj = ComObj::<Mutex<Skin>>::from_iface(this.cast(), vtable()).ok_or(D3DERR_INVALIDCALL)?;
    Ok(obj.inner.lock().unwrap_or_else(|e| e.into_inner()))
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if check(out, 1, true).is_err() {
        return E_POINTER;
    }
    if check(iid, 1, false).is_err() || state(this).is_err() {
        out.write_unaligned(null_mut());
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID_SKIN])
}

unsafe extern "win64" fn set_influences(
    this: This,
    index: u32,
    count: u32,
    vertices: *const u32,
    weights: *const f32,
) -> HRESULT {
    run(|| {
        let mut skin = state(this)?;
        let count = count as usize;
        let total = skin.total - skin.bone(index)?.influences.len() + count;
        if vertices.is_null() || weights.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        if total > MAX_LOCKED_BYTES / size_of::<Influence>() {
            return Err(E_OUTOFMEMORY);
        }
        check(vertices, count, false)?;
        check(weights, count, false)?;
        let mut values = storage(count)?;
        for i in 0..count {
            values.push((
                vertices.add(i).read_unaligned(),
                weights.add(i).read_unaligned(),
            ));
        }
        skin.bone_mut(index)?.influences = values;
        skin.total = total;
        Ok(())
    })
}

unsafe extern "win64" fn set_vertex(
    this: This,
    index: u32,
    influence: u32,
    weight: f32,
) -> HRESULT {
    run(|| {
        let mut skin = state(this)?;
        let value = skin
            .bone_mut(index)?
            .influences
            .get_mut(influence as usize)
            .ok_or(D3DERR_INVALIDCALL)?;
        value.1 = weight;
        Ok(())
    })
}
crate::win64_bridge!(fn set_vertex(This, u32, u32, f32) -> HRESULT);

unsafe extern "win64" fn num_influences(this: This, index: u32) -> u32 {
    state(this)
        .and_then(|s| Ok(s.bone(index)?.influences.len() as u32))
        .unwrap_or(0)
}

unsafe extern "win64" fn get_influences(
    this: This,
    index: u32,
    vertices: *mut u32,
    weights: *mut f32,
) -> HRESULT {
    run(|| {
        let skin = state(this)?;
        let values = &skin.bone(index)?.influences;
        if vertices.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        check(vertices, values.len(), true)?;
        if !weights.is_null() {
            check(weights, values.len(), true)?;
        }
        for (i, &(v, w)) in values.iter().enumerate() {
            vertices.add(i).write_unaligned(v);
            if !weights.is_null() {
                weights.add(i).write_unaligned(w);
            }
        }
        Ok(())
    })
}

unsafe extern "win64" fn get_vertex(
    this: This,
    index: u32,
    influence: u32,
    weight: *mut f32,
    vertex: *mut u32,
) -> HRESULT {
    run(|| {
        let skin = state(this)?;
        let &(v, w) = skin
            .bone(index)?
            .influences
            .get(influence as usize)
            .ok_or(D3DERR_INVALIDCALL)?;
        check(weight, 1, true)?;
        check(vertex, 1, true)?;
        weight.write_unaligned(w);
        vertex.write_unaligned(v);
        Ok(())
    })
}

unsafe extern "win64" fn num_bones(this: This) -> u32 {
    state(this).map_or(0, |s| s.bones.len() as u32)
}

unsafe extern "win64" fn find(this: This, index: u32, vertex: u32, out: *mut u32) -> HRESULT {
    run(|| {
        let skin = state(this)?;
        if vertex >= skin.vertices {
            return Err(D3DERR_INVALIDCALL);
        }
        check(out, 1, true)?;
        let i = skin
            .bone(index)?
            .influences
            .iter()
            .position(|&(v, _)| v == vertex)
            .ok_or(S_FALSE)?;
        out.write_unaligned(i as u32);
        Ok(())
    })
}

unsafe extern "win64" fn set_minimum(this: This, weight: f32) -> HRESULT {
    run(|| {
        if !weight.is_finite() || weight < 0.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        state(this)?.minimum = weight;
        Ok(())
    })
}
crate::win64_bridge!(fn set_minimum(This, f32) -> HRESULT);

unsafe extern "win64" fn get_minimum(this: This) -> f32 {
    state(this).map_or(0., |s| s.minimum)
}

unsafe extern "win64" fn set_name(this: This, index: u32, data: *const u8) -> HRESULT {
    run(|| {
        let mut skin = state(this)?;
        let bone = skin.bone_mut(index)?;
        let bytes = name_bytes(data)?.ok_or(D3DERR_INVALIDCALL)?;
        let mut name = storage(bytes.len() + 1)?;
        name.extend_from_slice(bytes);
        name.push(0);
        bone.name = name;
        Ok(())
    })
}

unsafe extern "win64" fn get_name(this: This, index: u32) -> *const u8 {
    state(this)
        .and_then(|s| {
            let name = &s.bone(index)?.name;
            Ok(if name.is_empty() {
                null()
            } else {
                name.as_ptr()
            })
        })
        .unwrap_or(null())
}

unsafe extern "win64" fn set_offset(this: This, index: u32, data: *const Matrix) -> HRESULT {
    run(|| {
        let skin = state(this)?;
        let bone = skin.bone(index)?;
        check(data, 1, false)?;
        bone.offset.get().write(data.read_unaligned());
        Ok(())
    })
}

unsafe extern "win64" fn get_offset(this: This, index: u32) -> *mut Matrix {
    state(this)
        .and_then(|s| Ok(s.bone(index)?.offset.get()))
        .unwrap_or(null_mut())
}

unsafe extern "win64" fn clone_skin(this: This, out: *mut *mut c_void) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        state(this)?.duplicate()?.publish(out);
        Ok(())
    })
}

unsafe extern "win64" fn remap(this: This, count: u32, indices: *const u32) -> HRESULT {
    run(|| state(this)?.remap(count, indices))
}

unsafe extern "win64" fn set_fvf(this: This, fvf: u32) -> HRESULT {
    run(|| {
        state(this)?.layout = Layout::from_fvf(fvf)?;
        Ok(())
    })
}

unsafe extern "win64" fn set_decl(this: This, elements: *const Element) -> HRESULT {
    run(|| {
        state(this)?.layout = Layout::read(elements)?;
        Ok(())
    })
}

unsafe extern "win64" fn get_fvf(this: This) -> u32 {
    state(this).map_or(0, |s| s.layout.fvf)
}

unsafe extern "win64" fn get_decl(this: This, out: *mut Element) -> HRESULT {
    run(|| {
        let skin = state(this)?;
        let len = skin.layout.count + 1;
        check(out, len, true)?;
        for (i, &elem) in skin.layout.elements[..len].iter().enumerate() {
            out.add(i).write_unaligned(elem);
        }
        Ok(())
    })
}

// A triangle can use the same bone through all three vertices. Keep a
// sorted (vertex,bone) index and count each active bone only once.
struct ActiveBones {
    vertices: u32,
    bones: usize,
    pairs: Vec<(u32, u32)>,
}

impl ActiveBones {
    fn collect(skin: &Skin) -> Hr<Self> {
        skin.valid_indices()?;
        let mut pairs = storage(skin.total)?;
        for (index, bone) in skin.bones.iter().enumerate() {
            for &(vertex, weight) in &bone.influences {
                if weight >= skin.minimum && weight != 0.0 {
                    pairs.push((vertex, index as u32));
                }
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        Ok(Self {
            vertices: skin.vertices,
            bones: skin.bones.len(),
            pairs,
        })
    }

    fn max_vertex(&self) -> u32 {
        self.pairs
            .chunk_by(|a, b| a.0 == b.0)
            .map(|group| group.len() as u32)
            .max()
            .unwrap_or(0)
    }

    fn max_face(&self, faces: &[[u32; 3]]) -> Hr<u32> {
        let mut seen = storage(self.bones)?;
        seen.resize(self.bones, usize::MAX);
        let mut max = 0;
        for (face, triangle) in faces.iter().enumerate() {
            let mut count = 0;
            for &vertex in triangle {
                let first = self.pairs.partition_point(|&(v, _)| v < vertex);
                for &(v, bone) in &self.pairs[first..] {
                    if v != vertex {
                        break;
                    }
                    let mark = &mut seen[bone as usize];
                    if *mark != face {
                        *mark = face;
                        count += 1;
                    }
                }
            }
            max = max.max(count);
        }
        Ok(max)
    }
}

unsafe extern "win64" fn max_vertex(this: This, out: *mut u32) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        out.write_unaligned(ActiveBones::collect(&*state(this)?)?.max_vertex());
        Ok(())
    })
}

// IDirect3DIndexBuffer9 GetDesc, Lock and Unlock use integer Win64 slots.
// No skin lock is held across guest code, even if the buffer reenters us.
unsafe fn triangles(ib: *mut c_void, count: u32, vertices: u32) -> Hr<Vec<[u32; 3]>> {
    let mut desc = D3DINDEXBUFFER_DESC::default();
    let fetch = checked_method(ib, 13)?;
    succeeded(crate::call_guest8(
        fetch,
        ib as u64,
        addr_of_mut!(desc) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    let wide = match desc.format {
        101 => false, // D3DFMT_INDEX16
        102 => true,  // D3DFMT_INDEX32
        _ => return Err(D3DERR_INVALIDCALL),
    };
    let bytes = count
        .checked_mul(if wide { 12 } else { 6 })
        .ok_or(D3DERR_INVALIDCALL)?;
    if desc.res_type != D3DRTYPE_INDEXBUFFER
        || bytes == 0
        || bytes > desc.size
        || bytes as usize > MAX_LOCKED_BYTES
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let lock = checked_method(ib, 11)?;
    let unlock = checked_method(ib, 12)?;
    let mut data = null_mut::<c_void>();
    succeeded(crate::call_guest8(
        lock,
        ib as u64,
        0,
        bytes as u64,
        addr_of_mut!(data) as u64,
        0x10,
        0,
        0,
        0,
    ) as HRESULT)?; // D3DLOCK_READONLY
    let decoded = super::mesh_cpu::read_triangles(data, count, vertices, wide);
    let hr = crate::call_guest8(unlock, ib as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
    let faces = decoded?;
    succeeded(hr)?;
    Ok(faces)
}

unsafe extern "win64" fn max_face(
    this: This,
    ib: *mut c_void,
    count: u32,
    out: *mut u32,
) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        let active = ActiveBones::collect(&*state(this)?)?;
        let faces = triangles(ib, count, active.vertices)?;
        let value = active.max_face(&faces)?;
        check(out, 1, true)?;
        out.write_unaligned(value);
        Ok(())
    })
}

impl Skin {
    unsafe fn update(
        &self,
        transforms: *const Matrix,
        inverse: *const Matrix,
        src: *const u8,
        dst: *mut u8,
    ) -> Hr {
        let layout = &self.layout;
        let count = self.vertices as usize;
        let size = count.checked_mul(layout.stride).ok_or(D3DERR_INVALIDCALL)?;
        if size == 0 {
            return Ok(());
        }
        if size > MAX_LOCKED_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        self.valid_indices()?;
        check(transforms, self.bones.len(), false)?;
        if !inverse.is_null() {
            check(inverse, self.bones.len(), false)?;
        }
        check(src, size, false)?;
        check(dst, size, true)?;
        // Do all validation and blending into private storage first, including
        // for partially overlapping source and destination ranges.
        let mut result = storage::<u8>(size)?;
        result.resize(size, 0);
        for elem in layout.attributes() {
            let offset = elem.offset as usize;
            let width = mesh::TYPE_SIZE[elem.elem_type as usize] as usize;
            if !matches!(elem.usage, POSITION | NORMAL) {
                for i in 0..count {
                    let start = layout.stride * i + offset;
                    std::ptr::copy_nonoverlapping(
                        src.add(start),
                        result.as_mut_ptr().add(start),
                        width,
                    );
                }
                continue;
            }
            if elem.method != 0 {
                log::warn!(
                    "ID3DXSkinInfo::UpdateSkinnedMesh cannot evaluate declaration method {} for usage {}",
                    elem.method, elem.usage
                );
                return Err(E_NOTIMPL);
            }
            // Accumulate in floating point and quantize only once. The
            // ordinary FLOAT3 path can accumulate directly in result.
            let mut packed = if elem.elem_type != FLOAT3 {
                let mut sums = storage(count)?;
                sums.resize(count, [0.0; 4]);
                Some(sums)
            } else {
                None
            };
            for (index, bone) in self.bones.iter().enumerate() {
                if bone.influences.is_empty() {
                    continue;
                }
                let inverse_position;
                let matrix = if elem.usage == NORMAL && !inverse.is_null() {
                    inverse.add(index)
                } else if elem.usage == POSITION && elem.usage_index == 1 {
                    // The SDK's UpdateSkinnedMesh remarks specify the bone
                    // inverse for POSITION1, distinct from the normal matrix.
                    inverse_position = math::mat_inv_val(&transforms.add(index).read_unaligned())
                        .ok_or(D3DERR_INVALIDCALL)?
                        .0;
                    &inverse_position
                } else {
                    transforms.add(index)
                };
                for &(vertex, weight) in &bone.influences {
                    if weight < self.minimum || weight == 0.0 {
                        continue;
                    }
                    let start = layout.stride * vertex as usize + offset;
                    if let Some(sums) = packed.as_mut() {
                        let data = std::slice::from_raw_parts(src.add(start), width);
                        let [x, y, z, w] = unpack(elem.elem_type, data)?;
                        let value = if elem.usage == NORMAL {
                            let mut n = Vec3::default();
                            math::vec3_transform_normal(&mut n, &Vec3 { x, y, z }, matrix);
                            [n.x, n.y, n.z, w]
                        } else if matches!(elem.elem_type, 3 | 4 | 5 | 7 | 8 | 10 | 12 | 16) {
                            let mut p = math::D3DXVECTOR4::default();
                            math::vec4_transform(&mut p, &math::D3DXVECTOR4 { x, y, z, w }, matrix);
                            [p.x, p.y, p.z, p.w]
                        } else {
                            let mut p = Vec3::default();
                            math::vec3_transform_coord(&mut p, &Vec3 { x, y, z }, matrix);
                            [p.x, p.y, p.z, 1.]
                        };
                        for (component, value) in sums[vertex as usize].iter_mut().zip(value) {
                            *component += weight * value;
                        }
                        continue;
                    }
                    let input = src.add(start).cast::<Vec3>();
                    let output = result.as_mut_ptr().add(start).cast::<Vec3>();
                    let mut transformed = Vec3::default();
                    if elem.usage == POSITION {
                        math::vec3_transform_coord(&mut transformed, input, matrix);
                    } else {
                        math::vec3_transform_normal(&mut transformed, input, matrix);
                    }
                    let mut sum = output.read_unaligned();
                    sum.x += weight * transformed.x;
                    sum.y += weight * transformed.y;
                    sum.z += weight * transformed.z;
                    output.write_unaligned(sum);
                }
            }
            if let Some(sums) = packed {
                for (i, value) in sums.into_iter().enumerate() {
                    let start = layout.stride * i + offset;
                    pack(elem.elem_type, value, &mut result[start..start + width])?;
                }
            }
        }
        // D3DX copies declared attributes and leaves padding alone.
        for elem in layout.attributes() {
            let offset = elem.offset as usize;
            let width = mesh::TYPE_SIZE[elem.elem_type as usize] as usize;
            for i in 0..count {
                let start = layout.stride * i + offset;
                std::ptr::copy_nonoverlapping(result.as_ptr().add(start), dst.add(start), width);
            }
        }
        Ok(())
    }
}

unsafe extern "win64" fn update(
    this: This,
    transforms: *const Matrix,
    inverse: *const Matrix,
    src: *const c_void,
    dst: *mut c_void,
) -> HRESULT {
    run(|| state(this)?.update(transforms, inverse, src.cast(), dst.cast()))
}

unsafe extern "win64" fn convert(
    this: This,
    mesh: *mut c_void,
    options: u32,
    adj_in: *const u32,
    adj_out: *mut u32,
    face_remap: *mut u32,
    vertex_remap: *mut *mut c_void,
    max_influences: *mut u32,
    combinations: *mut u32,
    table: *mut *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    run(|| {
        blended::convert(
            this,
            mesh,
            options,
            None,
            adj_in,
            blended::Outputs {
                adjacency: adj_out,
                face_remap,
                vertex_remap,
                max_influences,
                combinations,
                table,
                mesh: out,
            },
        )
    })
}

unsafe extern "win64" fn convert_indexed(
    this: This,
    mesh: *mut c_void,
    options: u32,
    palette_size: u32,
    adj_in: *const u32,
    adj_out: *mut u32,
    face_remap: *mut u32,
    vertex_remap: *mut *mut c_void,
    max_influences: *mut u32,
    combinations: *mut u32,
    table: *mut *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    run(|| {
        blended::convert(
            this,
            mesh,
            options,
            Some(palette_size),
            adj_in,
            blended::Outputs {
                adjacency: adj_out,
                face_remap,
                vertex_remap,
                max_influences,
                combinations,
                table,
                mesh: out,
            },
        )
    })
}

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 27]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID_SKIN, "ID3DXSkinInfo");
        [
            query as *const () as usize,
            com_add_ref::<Mutex<Skin>> as *const () as usize,
            com_release::<Mutex<Skin>> as *const () as usize,
            set_influences as *const () as usize,
            crate::bridge_entry!(set_vertex) as usize,
            num_influences as *const () as usize,
            get_influences as *const () as usize,
            get_vertex as *const () as usize,
            max_vertex as *const () as usize,
            num_bones as *const () as usize,
            find as *const () as usize,
            max_face as *const () as usize,
            crate::bridge_entry!(set_minimum) as usize,
            get_minimum as *const () as usize,
            set_name as *const () as usize,
            get_name as *const () as usize,
            set_offset as *const () as usize,
            get_offset as *const () as usize,
            clone_skin as *const () as usize,
            remap as *const () as usize,
            set_fvf as *const () as usize,
            set_decl as *const () as usize,
            get_fvf as *const () as usize,
            get_decl as *const () as usize,
            update as *const () as usize,
            convert as *const () as usize,
            convert_indexed as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn D3DXCreateSkinInfo(
    vertices: u32,
    decl: *const Element,
    bones: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        let layout = Layout::read(decl)?;
        Skin::new(vertices, layout, bones)?.publish(out);
        Ok(())
    })
}

pub unsafe extern "win64" fn D3DXCreateSkinInfoFVF(
    vertices: u32,
    fvf: u32,
    bones: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        let layout = Layout::from_fvf(fvf)?;
        Skin::new(vertices, layout, bones)?.publish(out);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn create(vertices: u32, fvf: u32, bones: u32) -> This {
        let mut raw = null_mut();
        assert_eq!(D3DXCreateSkinInfoFVF(vertices, fvf, bones, &mut raw), S_OK);
        raw.cast()
    }

    #[test]
    fn typed_skin_factories() {
        type FromDecl =
            unsafe extern "win64" fn(u32, *const Element, u32, *mut *mut c_void) -> HRESULT;
        type FromFvf = unsafe extern "win64" fn(u32, u32, u32, *mut *mut c_void) -> HRESULT;
        type FromBlended =
            unsafe extern "win64" fn(*mut c_void, u32, *const c_void, *mut *mut c_void) -> HRESULT;
        unsafe {
            for version in [24, 36, 43] {
                let dll = format!("d3dx9_{version}.dll");
                let by_decl: FromDecl =
                    std::mem::transmute(crate::lookup(&dll, "D3DXCreateSkinInfo").unwrap());
                let by_fvf: FromFvf =
                    std::mem::transmute(crate::lookup(&dll, "D3DXCreateSkinInfoFVF").unwrap());
                let by_blend: FromBlended = std::mem::transmute(
                    crate::lookup(&dll, "D3DXCreateSkinInfoFromBlendedMesh").unwrap(),
                );
                assert_eq!(
                    by_blend(null_mut(), 1, null(), null_mut()),
                    D3DERR_INVALIDCALL
                );
                let mut raw = [0x55u8; 10];
                let out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
                assert_eq!(by_decl(0, &mesh::END, 0, out), S_OK);
                let skin: This = out.read_unaligned().cast();
                assert_eq!(num_bones(skin), 0);
                assert_eq!(com_release(skin), 0);
                assert_eq!(by_fvf(4, 0x112, 3, out), S_OK);
                let skin: This = out.read_unaligned().cast();
                assert_eq!(get_fvf(skin), 0x112);
                assert_eq!(num_bones(skin), 3);
                assert_eq!(com_release(skin), 0);
                assert_eq!((raw[0], raw[9]), (0x55, 0x55));
            }
        }
    }

    #[test]
    fn declarations_names_and_raw_influences_survive_a_deep_clone() {
        unsafe {
            let mut bad = null_mut();
            assert_eq!(
                D3DXCreateSkinInfo(1, null(), 1, &mut bad),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXCreateSkinInfoFVF(1, 2, 1, null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXCreateSkinInfoFVF(1, 2, u32::MAX, &mut bad),
                E_OUTOFMEMORY
            );
            let skin = create(1, 0, 1);
            let mut q = null_mut();
            assert_eq!(query(skin, &IID_SKIN, &mut q), S_OK);
            assert_eq!(q, skin.cast());
            assert_eq!(com_release(skin), 1);
            assert_eq!(get_fvf(skin), 0);
            assert_eq!(get_minimum(skin), 0.);
            assert!(get_name(skin, 0).is_null());
            assert!(get_offset(skin, 1).is_null());
            let nonzero = Element {
                stream: 1,
                ..Element::default()
            };
            assert_eq!(set_decl(skin, &nonzero), D3DERR_INVALIDCALL);
            let missing_end = [Element::default(); mesh::MAX_DECLARATION];
            assert_eq!(set_decl(skin, missing_end.as_ptr()), D3DERR_INVALIDCALL);
            assert_eq!(set_fvf(skin, 2), S_OK);
            assert_eq!(set_fvf(skin, 1), D3DERR_INVALIDCALL);
            let mut raw = [0xccu8; 18];
            let out = raw.as_mut_ptr().add(1).cast::<Element>();
            assert_eq!(get_decl(skin, out), S_OK);
            assert_eq!(
                out.read_unaligned(),
                Element {
                    elem_type: FLOAT3,
                    ..Element::default()
                }
            );
            assert_eq!(out.add(1).read_unaligned(), mesh::END);
            assert_eq!((raw[0], raw[17]), (0xcc, 0xcc));
            assert_eq!(set_name(skin, 0, b"a\xff\0".as_ptr()), S_OK);
            assert_eq!(set_offset(skin, 0, &Matrix::identity()), S_OK);
            let sentinels = [0u32, 0x87654321];
            let weights = [0.5, f32::from_bits(0x7fc00004)];
            assert_eq!(
                set_influences(skin, 0, 2, sentinels.as_ptr(), weights.as_ptr()),
                S_OK
            );
            assert_eq!(
                set_influences(skin, 0, 2, null(), weights.as_ptr()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(num_influences(skin, 0), 2);
            assert_eq!(num_influences(skin, 1), 0);
            let mut copy = null_mut();
            assert_eq!(clone_skin(skin, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(clone_skin(skin, &mut copy), S_OK);
            let other: This = copy.cast();
            assert_ne!(get_name(skin, 0), get_name(other, 0));
            assert_ne!(get_offset(skin, 0), get_offset(other, 0));
            assert_eq!(com_release(skin), 0);
            assert_eq!(
                get_name(other, 0).cast::<[u8; 3]>().read_unaligned(),
                [b'a', 255, 0]
            );
            assert_eq!(get_offset(other, 0).read_unaligned(), Matrix::identity());
            let mut ids = [99u32; 2];
            let mut values = [0f32; 2];
            assert_eq!(
                get_influences(other, 0, ids.as_mut_ptr(), values.as_mut_ptr()),
                S_OK
            );
            assert_eq!(ids, sentinels);
            assert_eq!(values.map(f32::to_bits), weights.map(f32::to_bits));
            let mut bytes = [0x56u8; 12];
            assert_eq!(
                update(
                    other,
                    &Matrix::identity(),
                    null(),
                    bytes.as_ptr().cast(),
                    bytes.as_mut_ptr().cast()
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(bytes, [0x56; 12]);
            assert_eq!(
                set_influences(other, 0, 0, ids.as_ptr(), values.as_ptr()),
                S_OK
            );
            assert_eq!(get_influences(other, 0, ids.as_mut_ptr(), null_mut()), S_OK);
            assert_eq!(ids, sentinels);
            assert_eq!(com_release(other), 0);
        }
    }

    #[test]
    fn remap_duplicates_drops_and_rejects_invalid_indices_atomically() {
        unsafe {
            let skin = create(3, 2, 2);
            let ids = [2, 1];
            let w = [0.75, 1.];
            assert_eq!(set_influences(skin, 0, 2, ids.as_ptr(), w.as_ptr()), S_OK);
            assert_eq!(
                set_influences(skin, 1, 1, ids.as_ptr(), [0.25].as_ptr()),
                S_OK
            );
            let offset = get_offset(skin, 0);
            let mut index = 42;
            assert_eq!(find(skin, 0, 0, &mut index), S_FALSE);
            assert_eq!(index, 42);
            assert_eq!(find(skin, 0, 1, &mut index), S_OK);
            assert_eq!(index, 1);
            assert_eq!(max_vertex(skin, &mut index), S_OK);
            assert_eq!(index, 2);
            assert_eq!(remap(skin, 2, [0, 3].as_ptr()), D3DERR_INVALIDCALL);
            assert_eq!(num_influences(skin, 0), 2);
            assert_eq!(remap(skin, 3, [2, 0, 2].as_ptr()), S_OK);
            assert_eq!(offset, get_offset(skin, 0));
            assert_eq!(num_influences(skin, 1), 2);
            let mut weight = 0.;
            assert_eq!(get_vertex(skin, 0, 1, &mut weight, &mut index), S_OK);
            assert_eq!((index, weight), (2, 0.75));
            assert_eq!(set_vertex(skin, 1, 2, 0.5), D3DERR_INVALIDCALL);
            assert_eq!(set_vertex(skin, 1, 0, 0.5), S_OK);
            assert_eq!(get_vertex(skin, 1, 0, &mut weight, &mut index), S_OK);
            assert_eq!((index, weight), (0, 0.5));
            assert_eq!(set_minimum(skin, 0.5), S_OK);
            assert_eq!(max_vertex(skin, &mut index), S_OK);
            assert_eq!(index, 2);
            assert_eq!(set_minimum(skin, 0.6), S_OK);
            assert_eq!(max_vertex(skin, &mut index), S_OK);
            assert_eq!(index, 1);
            assert_eq!(com_release(skin), 0);
        }
    }

    #[test]
    fn software_skinning_distinguishes_inverse_normals_and_preserves_uvs() {
        unsafe {
            let skin = create(2, 0x112, 2); // XYZ | NORMAL | TEX1
            let vertex = 1u32;
            assert_eq!(set_influences(skin, 0, 1, &vertex, &0.25), S_OK);
            assert_eq!(set_influences(skin, 1, 1, &vertex, &0.75), S_OK);
            let mut transforms = [Matrix::identity(); 2];
            transforms[0].m[3][1] = 8.;
            transforms[1].m[0][0] = 2.;
            transforms[1].m[3][2] = -4.;
            let mut normals = [Matrix::identity(); 2];
            normals[1].m[0][0] = 0.5;
            let mut bytes = [0x99u8; 66];
            let raw = bytes.as_mut_ptr().add(1);
            let input = [2., 3., 4., 1., 0., 0., 0.125, 0.25];
            let a = raw.cast::<[f32; 8]>();
            let b = a.add(1);
            for (inverse, expected) in [(null(), 1.75), (normals.as_ptr(), 0.625)] {
                a.write_unaligned(input);
                b.write_unaligned(input);
                assert_eq!(
                    update(skin, transforms.as_ptr(), inverse, raw.cast(), raw.cast()),
                    S_OK
                );
                assert_eq!(a.read_unaligned(), [0., 0., 0., 0., 0., 0., 0.125, 0.25]);
                assert_eq!(
                    b.read_unaligned(),
                    [3.5, 5., 1., expected, 0., 0., 0.125, 0.25]
                );
                assert_eq!((bytes[0], bytes[65]), (0x99, 0x99));
            }
            let unsupported = [
                Element {
                    elem_type: 3,
                    method: 1,
                    ..Element::default()
                },
                mesh::END,
            ];
            assert_eq!(set_decl(skin, unsupported.as_ptr()), S_OK);
            let before = bytes;
            assert_eq!(
                update(skin, transforms.as_ptr(), null(), raw.cast(), raw.cast()),
                E_NOTIMPL
            );
            assert_eq!(bytes, before);
            assert_eq!(com_release(skin), 0);
        }
    }

    #[test]
    fn packed_skinning_applies_inverse_second_position_and_rounds_after_accumulation() {
        unsafe {
            let skin = create(1, 2, 2);
            let decl = [
                Element {
                    elem_type: 3,
                    ..Element::default()
                }, // FLOAT4
                Element {
                    offset: 16,
                    elem_type: 15,
                    usage_index: 1,
                    ..Element::default()
                }, // FLOAT16_2
                Element {
                    offset: 20,
                    elem_type: 14,
                    usage: NORMAL,
                    ..Element::default()
                }, // DEC3N
                mesh::END,
            ];
            assert_eq!(set_decl(skin, decl.as_ptr()), S_OK);
            assert_eq!(set_influences(skin, 0, 1, &0, &0.5), S_OK);
            assert_eq!(set_influences(skin, 1, 1, &0, &0.5), S_OK);
            let mut transforms = [Matrix::identity(); 2];
            transforms[0].m[3][0] = 4.;
            transforms[1].m[3][1] = 2.;
            let mut normals = [Matrix::identity(); 2];
            normals[1].m[0][0] = -0.5;
            let mut bytes = [0xcdu8; 26];
            let raw = bytes.as_mut_ptr().add(1);
            raw.cast::<[f32; 4]>().write_unaligned([2., 3., 4., 2.]);
            raw.add(16)
                .cast::<[u16; 2]>()
                .write_unaligned([0x4200, 0x4400]); // 3, 4
            raw.add(20).cast::<u32>().write_unaligned(511);
            assert_eq!(
                update(
                    skin,
                    transforms.as_ptr(),
                    normals.as_ptr(),
                    raw.cast(),
                    raw.cast()
                ),
                S_OK
            );
            assert_eq!(raw.cast::<[f32; 4]>().read_unaligned(), [6., 5., 4., 2.]);
            assert_eq!(
                raw.add(16).cast::<[u16; 2]>().read_unaligned(),
                [0x3c00, 0x4200]
            ); // 1, 3
            assert_eq!(raw.add(20).cast::<u32>().read_unaligned(), 128);
            assert_eq!((bytes[0], bytes[25]), (0xcd, 0xcd));
            transforms[0] = Matrix::default();
            let old = bytes;
            assert_eq!(
                update(
                    skin,
                    transforms.as_ptr(),
                    normals.as_ptr(),
                    raw.cast(),
                    raw.cast()
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(bytes, old);
            assert_eq!(com_release(skin), 0);
        }
    }

    #[repr(C)]
    struct IndexBuffer {
        slots: *const usize,
        owner: This,
        indices: [u8; 13],
        locks: u32,
        unlocks: u32,
        status: HRESULT,
    }

    unsafe extern "win64" fn describe(
        this: *mut IndexBuffer,
        out: *mut D3DINDEXBUFFER_DESC,
    ) -> HRESULT {
        if num_bones((*this).owner) != 3 {
            return D3DERR_INVALIDCALL;
        }
        out.write_unaligned(D3DINDEXBUFFER_DESC {
            format: 101,
            res_type: D3DRTYPE_INDEXBUFFER,
            size: 12,
            ..Default::default()
        });
        S_OK
    }
    unsafe extern "win64" fn lock(
        this: *mut IndexBuffer,
        offset: u32,
        len: u32,
        out: *mut *mut u8,
        flags: u32,
    ) -> HRESULT {
        if offset != 0 || len != 12 || flags != 0x10 {
            return D3DERR_INVALIDCALL;
        }
        (*this).locks += 1;
        out.write_unaligned((*this).indices.as_mut_ptr().add(1));
        S_OK
    }
    unsafe extern "win64" fn unlock(this: *mut IndexBuffer) -> HRESULT {
        (*this).unlocks += 1;
        (*this).status
    }

    #[test]
    fn faces_count_unique_bones_and_balance_buffer_locks() {
        unsafe {
            let skin = create(4, 2, 3);
            let slots = crate::com::register_vtable([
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
                lock as *const () as usize,
                unlock as *const () as usize,
                describe as *const () as usize,
            ]);
            let mut buffer = IndexBuffer {
                slots: slots.as_ptr(),
                owner: skin,
                indices: [0u8; 13],
                locks: 0,
                unlocks: 0,
                status: S_OK,
            };
            let ib = addr_of_mut!(buffer).cast();
            buffer
                .indices
                .as_mut_ptr()
                .add(1)
                .cast::<[u16; 6]>()
                .write_unaligned([0, 1, 0, 1, 2, 3]);
            for (index, vertices) in [[0, 1], [2, 3], [1, 3]].into_iter().enumerate() {
                assert_eq!(
                    set_influences(
                        skin,
                        index as u32,
                        2,
                        vertices.as_ptr(),
                        [0.5, 0.5].as_ptr()
                    ),
                    S_OK
                );
            }
            let mut n = 0;
            assert_eq!(max_face(skin, ib, 2, &mut n), S_OK);
            assert_eq!(n, 3);
            n = 77;
            buffer.status = E_NOTIMPL;
            assert_eq!(max_face(skin, ib, 2, &mut n), E_NOTIMPL);
            buffer.status = S_OK;
            buffer.indices[1] = 4;
            assert_eq!(max_face(skin, ib, 2, &mut n), D3DERR_INVALIDCALL);
            assert_eq!(max_face(skin, ib, 3, &mut n), D3DERR_INVALIDCALL);
            assert_eq!((buffer.locks, buffer.unlocks, n), (3, 3, 77));
            assert_eq!(com_release(skin), 0);
        }
    }
}
