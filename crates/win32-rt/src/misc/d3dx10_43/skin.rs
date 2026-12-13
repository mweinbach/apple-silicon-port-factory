// SPDX-License-Identifier: LGPL-2.1-or-later
//! CPU ID3DX10SkinInfo. The factory name is in Wine 12.0-rc2
//! dlls/d3dx10_43/d3dx10_43.spec. IID, channel layout and method order
//! follow the Microsoft DirectX SDK D3DX10Mesh.h interface declaration.
//! See Microsoft Learn, ID3DX10SkinInfo, Compact and DoSoftwareSkinning.
//! D3DX10 changes the bone count dynamically and describes each skinned
//! channel at call time. D3DX9 and D3DX10 share new-to-old remap logic.

use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_helper, register_vtable_once, ComObj, Guid,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::d3dx9_43::math::{self, D3DXMATRIX as Matrix, D3DXVECTOR3 as Vector};
use crate::misc::d3dx9_43::skin::{copy, remap_lists, storage};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Mutex, MutexGuard, OnceLock};

const IID_SKIN: Guid = guid("420bd604-1c76-4a34-a466-e45d0658a32c");
const NO_SCALING: u32 = 0;
const SCALE_TO_ONE: u32 = 1;
const SCALE_TO_TOTAL: u32 = 2;
const LIMIT: usize = 64 * 1024 * 1024;
type Influence = (u32, f32);
type Bone = Vec<Influence>;
type This = *mut ComObj<Mutex<Skin>>;
type Hr<T = ()> = Result<T, HRESULT>;

fn run(action: impl FnOnce() -> Hr) -> HRESULT {
    action().err().unwrap_or(S_OK)
}

fn check<T>(p: *const T, count: usize, write: bool) -> Hr {
    let bytes = count.checked_mul(size_of::<T>()).ok_or(E_INVALIDARG)?;
    if bytes != 0 && (p.is_null() || inaccessible(p as usize, bytes, write).is_some()) {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

fn weight(value: f32) -> Hr<f32> {
    if !value.is_finite() {
        crate::report_boundary_nan(
            "ID3DX10SkinInfo",
            &value as *const f32 as usize,
            4,
            "non-finite skin weight",
        );
    }
    if !(0.0..=1.0).contains(&value) {
        return Err(E_INVALIDARG);
    }
    Ok(value)
}

fn capacity<T>(len: usize, additional: usize) -> Hr<usize> {
    len.checked_add(additional)
        .filter(|&n| n <= LIMIT / size_of::<T>())
        .ok_or(E_OUTOFMEMORY)
}

#[derive(Default)]
struct Skin {
    vertices: u32,
    bones: Vec<Bone>,
    total: usize,
}

impl Skin {
    fn max_bone_influences(&self) -> u32 {
        self.bones.iter().map(Vec::len).max().unwrap_or(0) as u32
    }

    fn bone(&self, index: u32) -> Hr<&Bone> {
        self.bones.get(index as usize).ok_or(E_INVALIDARG)
    }
    fn bone_mut(&mut self, index: u32) -> Hr<&mut Bone> {
        self.bones.get_mut(index as usize).ok_or(E_INVALIDARG)
    }

    unsafe fn remap_bones(&mut self, count: usize, map: *const u32) -> Hr {
        capacity::<Bone>(0, count)?;
        check(map, count, false)?;
        let mut next = storage(count)?;
        let mut total = 0;
        for i in 0..count {
            let old = self.bone(map.add(i).read_unaligned())?;
            total = capacity::<Influence>(total, old.len())?;
            next.push(copy(old)?);
        }
        self.bones = next;
        self.total = total;
        Ok(())
    }

    unsafe fn remap_vertices(&mut self, count: u32, map: *const u32) -> Hr {
        capacity::<(u32, u32)>(0, count as usize)?;
        let (next, total) = remap_lists(
            self.vertices,
            count,
            map,
            self.bones.iter().map(Vec::as_slice),
        )
        .map_err(|hr| {
            if hr == E_OUTOFMEMORY {
                hr
            } else {
                E_INVALIDARG
            }
        })?;
        self.vertices = count;
        self.bones = next;
        self.total = total;
        Ok(())
    }

    unsafe fn add(
        &mut self,
        index: u32,
        count: usize,
        indices: *const u32,
        weights: *const f32,
    ) -> Hr {
        let bone = self.bone(index)?;
        let total = capacity::<Influence>(self.total, count)?;
        check(indices, count, false)?;
        check(weights, count, false)?;
        let mut added = storage(count)?;
        for i in 0..count {
            let v = indices.add(i).read_unaligned();
            if v >= self.vertices {
                return Err(E_INVALIDARG);
            }
            added.push((v, weight(weights.add(i).read_unaligned())?));
        }
        // FindBoneInfluenceIndex addresses a single entry per vertex.
        // Do not silently replace or double-count a repeated mapping.
        let mut mapped = storage(bone.len() + count)?;
        mapped.extend(bone.iter().chain(&added).map(|&(v, _)| v));
        mapped.sort_unstable();
        if mapped.windows(2).any(|v| v[0] == v[1]) {
            log::warn!(
                "ID3DX10SkinInfo::AddBoneInfluences received a repeated vertex for bone {index}"
            );
            return Err(E_INVALIDARG);
        }
        let bone = self.bone_mut(index)?;
        bone.try_reserve_exact(count).map_err(|_| E_OUTOFMEMORY)?;
        bone.extend(added);
        self.total = total;
        Ok(())
    }

    fn compact(&mut self, maximum: u32, scale: u32, minimum: f32) -> Hr {
        if !matches!(scale, NO_SCALING | SCALE_TO_ONE | SCALE_TO_TOTAL) {
            return Err(E_INVALIDARG);
        }
        let minimum = weight(minimum)?;
        // Learn specifies that a limit above GetMaxBoneInfluences is
        // ignored. This matters when many bones affect just one vertex.
        let limit = if maximum > self.max_bone_influences() {
            usize::MAX
        } else {
            maximum as usize
        };
        // Process each vertex in descending weight order. Ties use the
        // lower bone index. Write values back to the original positions
        // so surviving influence indices retain their list order.
        let mut entries = storage(self.total)?;
        for (bone, list) in self.bones.iter().enumerate() {
            for (i, &(vertex, w)) in list.iter().enumerate() {
                entries.push((vertex, w, bone as u32, i as u32));
            }
        }
        entries.sort_unstable_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.total_cmp(&a.1))
                .then(a.2.cmp(&b.2))
        });
        for group in entries.chunk_by(|a, b| a.0 == b.0) {
            let count = group.partition_point(|e| e.1 > minimum).min(limit);
            let factor = if scale == NO_SCALING || count == 0 {
                1.0
            } else {
                let kept: f64 = group[..count].iter().map(|e| f64::from(e.1)).sum();
                let target = if scale == SCALE_TO_ONE {
                    1.0
                } else {
                    group.iter().map(|e| f64::from(e.1)).sum()
                };
                target / kept
            };
            for (rank, &(_, w, bone, i)) in group.iter().enumerate() {
                self.bones[bone as usize][i as usize].1 = if rank < count {
                    (f64::from(w) * factor) as f32
                } else {
                    0.
                };
            }
        }
        self.total = 0;
        for bone in &mut self.bones {
            bone.retain(|&(_, w)| w > 0.);
            self.total += bone.len();
        }
        Ok(())
    }
}

unsafe fn object<'a>(this: This) -> Hr<&'a ComObj<Mutex<Skin>>> {
    if !this.is_aligned() {
        return Err(E_INVALIDARG);
    }
    check(this, 1, false)?;
    ComObj::from_iface(this.cast(), vtable()).ok_or(E_INVALIDARG)
}
unsafe fn state<'a>(this: This) -> Hr<MutexGuard<'a, Skin>> {
    Ok(object(this)?
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner()))
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if check(out, 1, true).is_err() {
        return E_POINTER;
    }
    if check(iid, 1, false).is_err() || object(this).is_err() {
        out.write_unaligned(null_mut());
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID_SKIN])
}

unsafe extern "win64" fn num_vertices(this: This) -> u32 {
    state(this).map_or(0, |s| s.vertices)
}
unsafe extern "win64" fn num_bones(this: This) -> u32 {
    state(this).map_or(0, |s| s.bones.len() as u32)
}
unsafe extern "win64" fn maximum(this: This) -> u32 {
    state(this).map_or(0, |s| s.max_bone_influences())
}

unsafe extern "win64" fn add_vertices(this: This, count: u32) -> HRESULT {
    run(|| {
        let mut s = state(this)?;
        s.vertices = capacity::<u32>(s.vertices as usize, count as usize)? as u32;
        Ok(())
    })
}
unsafe extern "win64" fn remap_vertices(this: This, count: u32, map: *const u32) -> HRESULT {
    run(|| state(this)?.remap_vertices(count, map))
}
unsafe extern "win64" fn add_bones(this: This, count: u32) -> HRESULT {
    run(|| {
        let mut s = state(this)?;
        let n = capacity::<Bone>(s.bones.len(), count as usize)?;
        s.bones
            .try_reserve_exact(count as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        s.bones.resize_with(n, Vec::new);
        Ok(())
    })
}
unsafe extern "win64" fn remove_bone(this: This, index: u32) -> HRESULT {
    run(|| {
        let mut s = state(this)?;
        let removed = s.bone(index)?.len();
        s.bones.remove(index as usize);
        s.total -= removed;
        Ok(())
    })
}
unsafe extern "win64" fn remap_bones(this: This, count: u32, map: *const u32) -> HRESULT {
    run(|| state(this)?.remap_bones(count as usize, map))
}
unsafe extern "win64" fn add_influences(
    this: This,
    bone: u32,
    count: u32,
    indices: *const u32,
    weights: *const f32,
) -> HRESULT {
    run(|| state(this)?.add(bone, count as usize, indices, weights))
}
unsafe extern "win64" fn clear(this: This, index: u32) -> HRESULT {
    run(|| {
        let mut s = state(this)?;
        let bone = s.bone_mut(index)?;
        let removed = bone.len();
        *bone = Vec::new();
        s.total -= removed;
        Ok(())
    })
}
unsafe extern "win64" fn influence_count(this: This, bone: u32) -> u32 {
    state(this)
        .and_then(|s| Ok(s.bone(bone)?.len() as u32))
        .unwrap_or(E_INVALIDARG as u32)
}
unsafe extern "win64" fn get_influences(
    this: This,
    bone: u32,
    offset: u32,
    count: u32,
    indices: *mut u32,
    weights: *mut f32,
) -> HRESULT {
    run(|| {
        let s = state(this)?;
        let end = offset.checked_add(count).ok_or(E_INVALIDARG)?;
        let values = s
            .bone(bone)?
            .get(offset as usize..end as usize)
            .ok_or(E_INVALIDARG)?;
        check(indices, values.len(), true)?;
        check(weights, values.len(), true)?;
        for (i, &(v, w)) in values.iter().enumerate() {
            indices.add(i).write_unaligned(v);
            weights.add(i).write_unaligned(w);
        }
        Ok(())
    })
}
unsafe extern "win64" fn find(this: This, bone: u32, vertex: u32, out: *mut u32) -> HRESULT {
    run(|| {
        let s = state(this)?;
        check(out, 1, true)?;
        let i = s
            .bone(bone)?
            .iter()
            .position(|&(v, _)| v == vertex)
            .ok_or(E_INVALIDARG)?;
        out.write_unaligned(i as u32);
        Ok(())
    })
}
unsafe extern "win64" fn set_weight(this: This, bone: u32, index: u32, value: f32) -> HRESULT {
    run(|| {
        let value = weight(value)?;
        let mut s = state(this)?;
        s.bone_mut(bone)?
            .get_mut(index as usize)
            .ok_or(E_INVALIDARG)?
            .1 = value;
        Ok(())
    })
}
crate::win64_bridge!(fn set_weight(This,u32,u32,f32)->HRESULT);

unsafe extern "win64" fn get_weight(this: This, bone: u32, index: u32, out: *mut f32) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        let s = state(this)?;
        let &(_, w) = s.bone(bone)?.get(index as usize).ok_or(E_INVALIDARG)?;
        out.write_unaligned(w);
        Ok(())
    })
}
unsafe extern "win64" fn compact(this: This, maximum: u32, scale: u32, minimum: f32) -> HRESULT {
    run(|| state(this)?.compact(maximum, scale, minimum))
}
crate::win64_bridge!(fn compact(This,u32,u32,f32)->HRESULT);

#[repr(C)]
#[derive(Clone, Copy)]
struct Channel {
    source: u32,
    destination: u32,
    normal: i32,
}
const _: () = assert!(size_of::<Channel>() == 12 && size_of::<Vector>() == 12);

fn span(vertices: usize, stride: usize, last: usize) -> Hr<usize> {
    if last > stride {
        return Err(E_INVALIDARG);
    }
    (vertices - 1)
        .checked_mul(stride)
        .and_then(|n| n.checked_add(last))
        .filter(|&n| n <= LIMIT)
        .ok_or(E_INVALIDARG)
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn software_skinning(
    this: This,
    start: u32,
    count: u32,
    source: *const u8,
    source_stride: u32,
    destination: *mut u8,
    destination_stride: u32,
    matrices: *const Matrix,
    inverse: *const Matrix,
    descriptors: *const Channel,
    channel_count: u32,
) -> HRESULT {
    run(|| {
        let skin = state(this)?;
        let end = start
            .checked_add(count)
            .filter(|&n| n <= skin.vertices)
            .ok_or(E_INVALIDARG)?;
        if count == 0 {
            return Ok(());
        }
        if channel_count == 0 || skin.bones.is_empty() {
            return Err(E_INVALIDARG);
        }
        let (channels, count) = (channel_count as usize, count as usize);
        let (src_stride, dst_stride) = (source_stride as usize, destination_stride as usize);
        let n = count.checked_mul(channels).ok_or(E_INVALIDARG)?;
        if n > LIMIT / size_of::<Vector>() || channels * size_of::<Vector>() > dst_stride {
            return Err(E_INVALIDARG);
        }
        check(descriptors, channels, false)?;
        let mut fields = storage(channels)?;
        for i in 0..channels {
            fields.push(descriptors.add(i).read_unaligned());
        }
        fields.sort_unstable_by_key(|c| c.destination);
        let mut src_end = 0usize;
        let mut dst_end = 0usize;
        for c in &fields {
            if (c.destination as usize) < dst_end {
                return Err(E_INVALIDARG);
            }
            src_end = src_end.max(c.source as usize + size_of::<Vector>());
            dst_end = c.destination as usize + size_of::<Vector>();
        }
        check(source, span(end as usize, src_stride, src_end)?, false)?;
        check(destination, span(count, dst_stride, dst_end)?, true)?;
        // A missing inverse-transpose argument explicitly selects the
        // ordinary matrices for normal channels in the D3DX10 interface.
        let inverse = if inverse.is_null() { matrices } else { inverse };
        if fields.iter().any(|c| c.normal == 0) {
            check(matrices, skin.bones.len(), false)?;
        }
        if fields.iter().any(|c| c.normal != 0) {
            check(inverse, skin.bones.len(), false)?;
        }
        // Blend into private storage before committing to support in-place
        // transforms, overlapping buffers, and distinct channel offsets.
        let mut result = storage(n)?;
        result.resize(n, Vector::default());
        for (b, bone) in skin.bones.iter().enumerate() {
            for &(vertex, w) in bone {
                if !(start..end).contains(&vertex) || w == 0. {
                    continue;
                }
                let input = source.add(vertex as usize * src_stride);
                let base = (vertex - start) as usize * channels;
                for (i, field) in fields.iter().enumerate() {
                    let point = input.add(field.source as usize).cast::<Vector>();
                    let mut value = Vector::default();
                    if field.normal != 0 {
                        math::vec3_transform_normal(&mut value, point, inverse.add(b));
                    } else {
                        math::vec3_transform_coord(&mut value, point, matrices.add(b));
                    }
                    let sum = &mut result[base + i];
                    sum.x += w * value.x;
                    sum.y += w * value.y;
                    sum.z += w * value.z;
                }
            }
        }
        if let Some(v) = result
            .iter()
            .find(|v| !v.x.is_finite() || !v.y.is_finite() || !v.z.is_finite())
        {
            crate::report_boundary_nan(
                "ID3DX10SkinInfo::DoSoftwareSkinning",
                v as *const Vector as usize,
                size_of::<Vector>(),
                "non-finite transformed vertex",
            );
            return Err(E_INVALIDARG);
        }
        for (i, record) in result.chunks_exact(channels).enumerate() {
            let dst = destination.add(i * dst_stride);
            for (channel, &vector) in fields.iter().zip(record) {
                dst.add(channel.destination as usize)
                    .cast::<Vector>()
                    .write_unaligned(vector);
            }
        }
        Ok(())
    })
}
// All eleven Win64 slots are significant, including both trailing pointers
// and the final UINT on the stack.
crate::win64_bridge!(fn software_skinning(
    This,u32,u32,*const u8,u32,*mut u8,u32,*const Matrix,*const Matrix,*const Channel,u32
)->HRESULT);

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID_SKIN, "ID3DX10SkinInfo");
        [
            query as *const () as usize,
            com_add_ref::<Mutex<Skin>> as *const () as usize,
            com_release::<Mutex<Skin>> as *const () as usize,
            num_vertices as *const () as usize,
            num_bones as *const () as usize,
            maximum as *const () as usize,
            add_vertices as *const () as usize,
            remap_vertices as *const () as usize,
            add_bones as *const () as usize,
            remove_bone as *const () as usize,
            remap_bones as *const () as usize,
            add_influences as *const () as usize,
            clear as *const () as usize,
            influence_count as *const () as usize,
            get_influences as *const () as usize,
            find as *const () as usize,
            crate::bridge_entry!(set_weight) as usize,
            get_weight as *const () as usize,
            crate::bridge_entry!(compact) as usize,
            crate::bridge_entry!(software_skinning) as usize,
        ]
    })
}

pub unsafe extern "win64" fn D3DX10CreateSkinInfo(out: *mut *mut c_void) -> HRESULT {
    run(|| {
        check(out, 1, true)?;
        let object = ComObj::new(vtable(), Mutex::new(Skin::default()));
        out.write_unaligned(object.cast());
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IUnknown;
    use crate::types::E_NOINTERFACE;
    use std::ptr::null;

    struct Owner(This);
    impl Owner {
        unsafe fn new(vertices: u32, bones: u32) -> Self {
            let mut bytes = [0xcdu8; 10];
            let slot = bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(D3DX10CreateSkinInfo(slot), S_OK);
            let object = slot.read_unaligned().cast::<ComObj<Mutex<Skin>>>();
            assert_eq!((bytes[0], bytes[9]), (0xcd, 0xcd));
            assert_eq!(
                (num_vertices(object), num_bones(object), maximum(object)),
                (0, 0, 0)
            );
            assert_eq!(add_vertices(object, vertices), S_OK);
            assert_eq!(add_bones(object, bones), S_OK);
            Self(object)
        }
        unsafe fn list(&self, bone: u32) -> Bone {
            let count = influence_count(self.0, bone);
            assert!(count < 100);
            let mut indices = vec![0u32; count as usize];
            let mut weights = vec![0f32; count as usize];
            assert_eq!(
                get_influences(
                    self.0,
                    bone,
                    0,
                    count,
                    indices.as_mut_ptr(),
                    weights.as_mut_ptr()
                ),
                S_OK
            );
            indices.into_iter().zip(weights).collect()
        }
        unsafe fn mix(&self, slot: usize, a: u32, b: u32, c: f32) -> HRESULT {
            crate::call_guest8_xmm(
                vtable().add(slot).read(),
                self.0 as u64,
                a as u64,
                b as u64,
                0,
                0,
                0,
                0,
                0,
                [0, 0, 0, c.to_bits() as u128],
            )
            .0 as HRESULT
        }
        unsafe fn add(&self, bone: u32, vertices: &[u32], weights: &[f32]) {
            assert_eq!(vertices.len(), weights.len());
            assert_eq!(
                add_influences(
                    self.0,
                    bone,
                    vertices.len() as u32,
                    vertices.as_ptr(),
                    weights.as_ptr()
                ),
                S_OK
            );
        }
    }
    impl Drop for Owner {
        fn drop(&mut self) {
            unsafe { assert_eq!(com_release(self.0), 0) }
        }
    }

    #[test]
    fn empty_factory_query_identity_and_typed_slots() {
        unsafe {
            assert_eq!(D3DX10CreateSkinInfo(null_mut()), E_INVALIDARG);
            let owner = Owner::new(4, 2);
            let p = owner.0;
            assert_eq!((*p).vtbl, vtable());
            for iid in [IID_IUnknown, IID_SKIN] {
                let mut arg = [0u8; 17];
                let guid = arg.as_mut_ptr().add(1).cast::<Guid>();
                guid.write_unaligned(iid);
                let mut out = null_mut();
                assert_eq!(query(p, guid, &mut out), S_OK);
                assert_eq!(out, p.cast());
                assert_eq!(com_release(p), 1);
            }
            let mut out = p.cast::<c_void>();
            let other = guid("11eaa540-f9a6-4d49-ae6a-e19221f70cc4");
            assert_eq!(query(p, &other, &mut out), E_NOINTERFACE);
            assert!(out.is_null());
            assert_eq!(query(p, &IID_SKIN, null_mut()), E_POINTER);
            assert_eq!(num_vertices(p), 4);
            assert_eq!(num_bones(p), 2);
            assert_eq!(add_bones(p, u32::MAX), E_OUTOFMEMORY);
            assert_eq!(add_vertices(p, u32::MAX), E_OUTOFMEMORY);
            assert_eq!((num_vertices(p), num_bones(p)), (4, 2));
            assert_eq!(
                vtable().add(19).read(),
                crate::bridge_entry!(software_skinning) as usize
            );
            for (i, expected) in [(3, 4), (4, 2), (5, 0)] {
                assert_eq!(
                    crate::com::com_call_slot_raw(p.cast(), i, &[]),
                    Some(expected)
                );
            }
        }
    }

    #[test]
    fn influence_ranges_and_xmm_mutation_preserve_state_after_invalid_additions() {
        unsafe {
            let owner = Owner::new(6, 2);
            let p = owner.0;
            let mut bytes = [0xccu8; 26];
            let idx = bytes.as_mut_ptr().add(1).cast::<u32>();
            let weights = idx.add(3).cast::<f32>();
            idx.cast::<[u32; 3]>().write_unaligned([4, 2, 1]);
            weights.cast::<[f32; 3]>().write_unaligned([0.2, 0.4, 0.6]);
            assert_eq!(add_influences(p, 1, 3, idx, weights), S_OK);
            owner.add(1, &[3], &[0.7]);
            assert_eq!(maximum(p), 4);
            assert_eq!(influence_count(p, 2), E_INVALIDARG as u32);
            assert_eq!(find(p, 1, 2, idx), S_OK);
            assert_eq!(idx.read_unaligned(), 1);
            assert_eq!(find(p, 1, 0, idx), E_INVALIDARG);
            assert_eq!(idx.read_unaligned(), 1);
            assert_eq!(owner.mix(16, 1, 1, 0.75), S_OK);
            assert_eq!(get_weight(p, 1, 1, weights), S_OK);
            assert_eq!(weights.read_unaligned(), 0.75);
            for value in [-0.1, 1.1, f32::INFINITY, f32::NAN] {
                assert_eq!(owner.mix(16, 1, 1, value), E_INVALIDARG);
            }
            assert_eq!(get_influences(p, 1, 1, 2, idx, weights), S_OK);
            assert_eq!(idx.cast::<[u32; 2]>().read_unaligned(), [2, 1]);
            assert_eq!(weights.cast::<[f32; 2]>().read_unaligned(), [0.75, 0.6]);
            let old = bytes;
            for (offset, count) in [(3, 2), (0, u32::MAX), (u32::MAX, 1)] {
                assert_eq!(
                    get_influences(p, 1, offset, count, idx, weights),
                    E_INVALIDARG
                );
            }
            assert_eq!(get_influences(p, 1, 0, 1, idx, null_mut()), E_INVALIDARG);
            assert_eq!(bytes, old);
            for (vertices, w) in [
                ([0, 6], [0.25, 0.5]),
                ([0, 2], [0.25, 0.5]),
                ([0, 5], [0.25, 1.5]),
            ] {
                assert_eq!(
                    add_influences(p, 1, 2, vertices.as_ptr(), w.as_ptr()),
                    E_INVALIDARG
                );
            }
            assert_eq!(
                add_influences(p, 1, u32::MAX, null(), null()),
                E_OUTOFMEMORY
            );
            assert_eq!(owner.list(1), [(4, 0.2), (2, 0.75), (1, 0.6), (3, 0.7)]);
            assert_eq!(clear(p, 1), S_OK);
            assert_eq!(maximum(p), 0);
            assert_eq!((bytes[0], bytes[25]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn remapping_can_duplicate_and_drop_bones_and_vertices_atomically() {
        unsafe {
            let owner = Owner::new(4, 3);
            owner.add(0, &[0, 1, 2], &[0.1, 0.2, 0.3]);
            owner.add(1, &[3], &[1.]);
            owner.add(2, &[1], &[0.4]);
            let p = owner.0;
            assert_eq!(remap_vertices(p, 2, [0, 4].as_ptr()), E_INVALIDARG);
            assert_eq!(remap_bones(p, 2, [0, 3].as_ptr()), E_INVALIDARG);
            assert_eq!((num_vertices(p), num_bones(p), maximum(p)), (4, 3, 3));
            assert_eq!(remap_vertices(p, 4, [2, 1, 0, 1].as_ptr()), S_OK);
            assert_eq!(owner.list(0), [(2, 0.1), (1, 0.2), (3, 0.2), (0, 0.3)]);
            assert!(owner.list(1).is_empty());
            assert_eq!(owner.list(2), [(1, 0.4), (3, 0.4)]);
            assert_eq!(remap_bones(p, 3, [2, 0, 2].as_ptr()), S_OK);
            assert_eq!(owner.list(0), owner.list(2));
            assert_eq!(set_weight(p, 0, 0, 0.9), S_OK);
            assert_eq!(owner.list(2), [(1, 0.4), (3, 0.4)]);
            assert_eq!(remove_bone(p, 1), S_OK);
            assert_eq!(remove_bone(p, 2), E_INVALIDARG);
            assert_eq!((num_bones(p), maximum(p)), (2, 2));
            assert_eq!(state(p).unwrap().total, 4);
            assert_eq!(clear(p, 0), S_OK);
            assert_eq!(state(p).unwrap().total, 2);
        }
    }

    #[test]
    fn compact_keeps_strongest_weights_and_supports_all_three_scaling_modes() {
        unsafe {
            for (scale, expected) in [
                (NO_SCALING, [0.25, 0.375]),
                (SCALE_TO_ONE, [0.4, 0.6]),
                (SCALE_TO_TOTAL, [0.3, 0.45]),
            ] {
                let owner = Owner::new(2, 3);
                owner.add(0, &[0, 1], &[0.125, 0.5]);
                owner.add(1, &[0, 1], &[0.25, 0.25]);
                owner.add(2, &[0, 1], &[0.375, 0.25]);
                assert_eq!(owner.mix(18, 2, 3, 0.1), E_INVALIDARG);
                assert_eq!(owner.mix(18, 2, scale, -0.1), E_INVALIDARG);
                assert_eq!(owner.mix(18, 2, scale, 0.125), S_OK);
                assert_eq!(owner.list(0).len(), 1);
                assert_eq!(owner.list(0)[0].0, 1);
                assert_eq!(owner.list(1)[0], (0, expected[0]));
                assert_eq!(owner.list(1)[1].0, 1);
                assert_eq!(owner.list(2), [(0, expected[1])]);
                assert_eq!(state(owner.0).unwrap().total, 4);
                assert_eq!(compact(owner.0, 0, scale, 0.), S_OK);
                assert_eq!(maximum(owner.0), 0);
            }
        }
    }

    #[test]
    fn compact_ignores_limit_above_reported_maximum_but_keeps_threshold_and_scale() {
        unsafe {
            let owner = Owner::new(1, 4);
            for (bone, w) in [0.125, 0.25, 0.5, 0.125].into_iter().enumerate() {
                owner.add(bone as u32, &[0], &[w]);
            }
            assert_eq!(maximum(owner.0), 1);
            assert_eq!(owner.mix(18, 2, SCALE_TO_TOTAL, 0.1), S_OK);
            assert_eq!(state(owner.0).unwrap().total, 4);
            assert_eq!(owner.mix(18, 2, SCALE_TO_ONE, 0.125), S_OK);
            assert!(owner.list(0).is_empty() && owner.list(3).is_empty());
            assert_eq!(owner.list(1), [(0, 1. / 3.)]);
            assert_eq!(owner.list(2), [(0, 2. / 3.)]);
            assert_eq!(owner.mix(18, 1, SCALE_TO_TOTAL, 0.), S_OK);
            assert_eq!(owner.list(2), [(0, 1.)]);
            assert_eq!(state(owner.0).unwrap().total, 1);
        }
    }

    #[test]
    fn unaligned_permutations_then_compact_preserve_sparse_source_mapping() {
        unsafe {
            // Destination-to-source maps deliberately contain non-involutive
            // cycles, duplicates, holes and permutations of bone lists.
            let vertices = [4u32, 2, 1, 5, 0, 4, 2];
            let bones = [1u32, 3, 0, 1];
            let input = [
                [(4u32, 0.5f32), (0, 0.375), (2, 0.25)],
                [(1, 0.25), (4, 0.125), (5, 0.5)],
                [(3, 0.75), (1, 0.125), (5, 0.5)],
                [(2, 0.5), (4, 0.25), (0, 0.625)],
            ];
            for scale in [NO_SCALING, SCALE_TO_ONE, SCALE_TO_TOTAL] {
                let owner = Owner::new(6, 4);
                for (b, list) in input.iter().enumerate() {
                    owner.add(b as u32, &list.map(|e| e.0), &list.map(|e| e.1));
                }
                let mut data = [0xcdu8; 46];
                let vp = data.as_mut_ptr().add(1).cast::<u32>();
                let bp = vp.add(7);
                vp.cast::<[u32; 7]>().write_unaligned(vertices);
                bp.cast::<[u32; 4]>().write_unaligned(bones);
                assert_eq!(remap_vertices(owner.0, 7, vp), S_OK);
                assert_eq!(remap_bones(owner.0, 4, bp), S_OK);
                assert_eq!(owner.mix(18, 2, scale, 0.125), S_OK);
                let mut actual: [Vec<(u32, f32)>; 4] = std::array::from_fn(|_| Vec::new());
                for (v, &src) in vertices.iter().enumerate() {
                    let mut values = Vec::new();
                    let mut total = 0.;
                    for (b, &old) in bones.iter().enumerate() {
                        if let Some(&(_, w)) = input[old as usize].iter().find(|e| e.0 == src) {
                            total += w;
                            if w > 0.125 {
                                values.push((b, w));
                            }
                        }
                    }
                    values.sort_by(|a, b| b.1.total_cmp(&a.1));
                    values.truncate(2);
                    let kept: f32 = values.iter().map(|e| e.1).sum();
                    for (b, w) in values {
                        let value = match scale {
                            NO_SCALING => w,
                            SCALE_TO_ONE => w / kept,
                            _ => w * total / kept,
                        };
                        actual[b].push((v as u32, value));
                    }
                }
                let mut count = 0;
                for (b, expected) in actual.iter().enumerate() {
                    let mut list = owner.list(b as u32);
                    list.sort_by_key(|e| e.0);
                    assert_eq!(&list, expected);
                    count += list.len();
                }
                assert_eq!(state(owner.0).unwrap().total, count);
                assert_eq!((data[0], data[45]), (0xcd, 0xcd));
            }
        }
    }

    #[test]
    fn skinning_respects_offsets_strides_subranges_and_distinct_normal_matrices() {
        unsafe {
            let owner = Owner::new(4, 2);
            owner.add(0, &[1, 2], &[0.25, 0.75]);
            owner.add(1, &[1, 2], &[0.75, 0.25]);
            let mut source = [0xacu8; 118];
            let src = source.as_mut_ptr().add(1);
            for i in 0..4 {
                src.add(29 * i + 1)
                    .cast::<[f32; 3]>()
                    .write_unaligned([i as f32, 2., 3.]);
                src.add(29 * i + 14)
                    .cast::<[f32; 3]>()
                    .write_unaligned([1., 2., 0.]);
            }
            let transforms = [
                math::mat_translation_val(4., 0., 0.),
                math::mat_translation_val(0., 8., 0.),
            ];
            let normals = [math::mat_scaling_val(2., 0.5, 1.), Matrix::identity()];
            let fields = [
                Channel {
                    source: 1,
                    destination: 15,
                    normal: 0,
                },
                Channel {
                    source: 14,
                    destination: 0,
                    normal: -1,
                },
            ];
            let mut raw = [0u8; 25];
            let desc = raw.as_mut_ptr().add(1).cast::<Channel>();
            desc.cast::<[Channel; 2]>().write_unaligned(fields);
            let mut output = [0xcdu8; 64];
            let dst = output.as_mut_ptr().add(1);
            #[cfg(target_arch = "aarch64")]
            let hr = software_skinning::bridge(
                owner.0 as u64,
                1,
                2,
                src as u64,
                29,
                dst as u64,
                31,
                transforms.as_ptr() as u64,
                normals.as_ptr() as u64,
                desc as u64,
                2,
                0,
                0,
                0,
                0,
                0,
                0.,
                0.,
                0.,
                0.,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let hr = software_skinning(
                owner.0,
                1,
                2,
                src,
                29,
                dst,
                31,
                transforms.as_ptr(),
                normals.as_ptr(),
                desc,
                2,
            );
            assert_eq!(hr, S_OK);
            for (i, (position, normal)) in [
                ([2., 8., 3.], [1.25, 1.75, 0.]),
                ([5., 4., 3.], [1.75, 1.25, 0.]),
            ]
            .into_iter()
            .enumerate()
            {
                let record = dst.add(i * 31);
                assert_eq!(record.cast::<[f32; 3]>().read_unaligned(), normal);
                assert_eq!(record.add(15).cast::<[f32; 3]>().read_unaligned(), position);
                assert_eq!(record.add(12).read(), 0xcd);
                assert_eq!(record.add(27).read(), 0xcd);
            }
            assert_eq!((output[0], output[63]), (0xcd, 0xcd));
            assert_eq!(
                software_skinning(
                    owner.0,
                    1,
                    2,
                    src,
                    29,
                    src.add(29),
                    29,
                    transforms.as_ptr(),
                    null(),
                    desc,
                    2
                ),
                S_OK
            );
            assert_eq!(
                src.add(29).cast::<[f32; 3]>().read_unaligned(),
                [1., 2., 0.]
            );
            assert_eq!(
                src.add(29 + 15).cast::<[f32; 3]>().read_unaligned(),
                [2., 8., 3.]
            );
        }
    }

    #[test]
    fn invalid_skinning_inputs_never_write_partial_results() {
        unsafe {
            let owner = Owner::new(2, 1);
            owner.add(0, &[0, 1], &[1., 1.]);
            let source = [0u8; 24];
            let mut output = [0xabu8; 24];
            let field = Channel {
                source: 0,
                destination: 0,
                normal: 0,
            };
            let mut run = |start, count, stride, fields: *const Channel, n, m| {
                software_skinning(
                    owner.0,
                    start,
                    count,
                    source.as_ptr(),
                    12,
                    output.as_mut_ptr(),
                    stride,
                    m,
                    null(),
                    fields,
                    n,
                )
            };
            let m = Matrix::identity();
            assert_eq!(run(1, 2, 12, &field, 1, &m), E_INVALIDARG);
            assert_eq!(run(0, 2, 11, &field, 1, &m), E_INVALIDARG);
            assert_eq!(run(0, 1, 24, [field; 2].as_ptr(), 2, &m), E_INVALIDARG);
            assert_eq!(run(0, 2, 12, &field, 1, null()), E_INVALIDARG);
            assert_eq!(run(0, 2, 12, &field, 1, &Matrix::default()), E_INVALIDARG);
            assert_eq!(run(0, 2, 12, null(), 1, &m), E_INVALIDARG);
            assert_eq!(run(0, 2, 12, &field, u32::MAX, &m), E_INVALIDARG);
            assert_eq!(output, [0xab; 24]);
        }
    }
}
