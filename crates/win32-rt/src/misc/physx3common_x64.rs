//! `physx3common_x64.dll` — native Rust replacement for NVIDIA PhysX 3.4.2 Common (`PhysX3Common_x64.dll`).
//!
//! Implements all 11 exports, including `PxCreateCollection` with the exact `0x78`-byte
//! `Cm::Collection` (`Ps::CoalescedHashMap`) layout, full `PxGeometryQuery` routines
//! (`getWorldBounds`, `pointDistance`, `raycast`, `overlap`, `sweep`, `computePenetration`)
//! for all 7 PhysX 3.4 geometry types (`PxSphereGeometry`, `PxPlaneGeometry`, `PxCapsuleGeometry`,
//! `PxBoxGeometry`, `PxConvexMeshGeometry`, `PxTriangleMeshGeometry`, and `PxHeightFieldGeometry`),
//! plus `PxMeshQuery` (`getTriangle`, `findOverlapTriangleMesh`, `sweep`).

use crate::misc::pxfoundation_x64::{
    allocator_allocate, allocator_deallocate, shortest_rotation_quat,
};
use crate::{Export, Ptr};
use std::ffi::c_void;
use std::sync::Once;

pub static ORDINALS: &[(u16, &str)] = &[];

static REGISTER_VTABLES: Once = Once::new();

const EOL: u32 = 0xffff_ffff;
const PX_MAX_BOUNDS_EXTENTS: f32 = f32::MAX * 0.25;

// ---------------------------------------------------------------------------
// PxCollection / Cm::Collection (`CmCollection.h` + `PsHashInternals.h`)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HashEntry {
    pub first: u64,
    pub second: u64,
}
const _: () = assert!(std::mem::size_of::<HashEntry>() == 0x10);

/// Exact `0x38`-byte layout of `physx::shdfnd::internal::HashBase` (`PsHashInternals.h`).
#[repr(C)]
pub struct PsHashBase {
    pub buffer: *mut u8,         // +0x00
    pub entries: *mut HashEntry, // +0x08
    pub entries_next: *mut u32,  // +0x10
    pub hash: *mut u32,          // +0x18
    pub entries_capacity: u32,   // +0x20
    pub hash_size: u32,          // +0x24
    pub load_factor: f32,        // +0x28 (0.75)
    pub free_list: u32,          // +0x2c (EOL)
    pub timestamp: u32,          // +0x30
    pub entries_count: u32,      // +0x34
}
const _: () = assert!(std::mem::size_of::<PsHashBase>() == 0x38);

/// Exact `0x78`-byte layout of `physx::Cm::Collection` (`CmCollection.h`).
#[repr(C)]
pub struct CmCollection {
    pub vtbl: *const [Ptr; 16], // +0x00
    pub ids: PsHashBase,        // +0x08..+0x40 (`IdToObjectMap`: key=id, val=obj)
    pub objects: PsHashBase,    // +0x40..+0x78 (`ObjectToIdMap`: key=obj, val=id)
}
const _: () = assert!(std::mem::size_of::<CmCollection>() == 0x78);

#[inline]
pub fn physx_hash_u64(mut k: u64) -> u32 {
    k = k.wrapping_add(!(k << 32));
    k ^= k >> 22;
    k = k.wrapping_add(!(k << 13));
    k ^= k >> 8;
    k = k.wrapping_add(k << 3);
    k ^= k >> 15;
    k = k.wrapping_add(!(k << 27));
    k ^= k >> 31;
    k as u32
}

unsafe fn hash_base_init(h: *mut PsHashBase, initial_size: u32) {
    (*h).buffer = std::ptr::null_mut();
    (*h).entries = std::ptr::null_mut();
    (*h).entries_next = std::ptr::null_mut();
    (*h).hash = std::ptr::null_mut();
    (*h).entries_capacity = 0;
    (*h).hash_size = 0;
    (*h).load_factor = 0.75;
    (*h).free_list = EOL;
    (*h).timestamp = 0;
    (*h).entries_count = 0;
    if initial_size > 0 {
        hash_base_reserve(h, initial_size);
    }
}

unsafe fn hash_base_reserve(h: *mut PsHashBase, mut size: u32) {
    if !size.is_power_of_two() {
        size = size.next_power_of_two();
    }
    let new_hash_size = size;
    let new_entries_cap = ((new_hash_size as f32) * (*h).load_factor) as u32;
    let hash_bytes = (new_hash_size as usize) * 4;
    let next_bytes = (new_entries_cap as usize) * 4;
    let mut entries_off = hash_bytes + next_bytes;
    entries_off = (entries_off + 15) & !15;
    let total_bytes = entries_off + (new_entries_cap as usize) * std::mem::size_of::<HashEntry>();

    let new_buf = allocator_allocate(
        std::ptr::null_mut(),
        total_bytes,
        b"HashBase\0".as_ptr(),
        b"PsHashInternals.h\0".as_ptr(),
        372,
    ) as *mut u8;
    if new_buf.is_null() {
        return;
    }
    let new_hash = new_buf as *mut u32;
    let new_next = new_buf.add(hash_bytes) as *mut u32;
    let new_entries = new_buf.add(entries_off) as *mut HashEntry;

    std::ptr::write_bytes(new_hash as *mut u8, 0xff, hash_bytes);
    for i in 0..((*h).entries_count as usize) {
        let entry = *(*h).entries.add(i);
        let bucket = (physx_hash_u64(entry.first) & (new_hash_size - 1)) as usize;
        *new_next.add(i) = *new_hash.add(bucket);
        *new_hash.add(bucket) = i as u32;
        *new_entries.add(i) = entry;
    }
    for i in ((*h).entries_count)..new_entries_cap {
        *new_next.add(i as usize) = if i + 1 < new_entries_cap { i + 1 } else { EOL };
    }
    (*h).free_list = if (*h).entries_count < new_entries_cap {
        (*h).entries_count
    } else {
        EOL
    };

    if !(*h).buffer.is_null() {
        allocator_deallocate(std::ptr::null_mut(), (*h).buffer as *mut c_void);
    }
    (*h).buffer = new_buf;
    (*h).hash = new_hash;
    (*h).hash_size = new_hash_size;
    (*h).entries_next = new_next;
    (*h).entries = new_entries;
    (*h).entries_capacity = new_entries_cap;
}

unsafe fn hash_base_find(h: *const PsHashBase, key: u64) -> *mut HashEntry {
    if (*h).hash.is_null() || (*h).hash_size == 0 {
        return std::ptr::null_mut();
    }
    let bucket = (physx_hash_u64(key) & ((*h).hash_size - 1)) as usize;
    let mut idx = *(*h).hash.add(bucket);
    while idx != EOL && idx < (*h).entries_capacity {
        let entry = (*h).entries.add(idx as usize);
        if (*entry).first == key {
            return entry;
        }
        idx = *(*h).entries_next.add(idx as usize);
    }
    std::ptr::null_mut()
}

unsafe fn hash_base_insert(h: *mut PsHashBase, key: u64, val: u64) -> bool {
    let existing = hash_base_find(h, key);
    if !existing.is_null() {
        (*existing).second = val;
        return false;
    }
    if (*h).free_list == EOL || (*h).entries_count >= (*h).entries_capacity {
        let next_sz = if (*h).hash_size == 0 {
            64
        } else {
            (*h).hash_size * 2
        };
        hash_base_reserve(h, next_sz);
    }
    let idx = (*h).entries_count;
    (*h).entries_count += 1;
    if (*h).free_list != EOL && !(*h).entries_next.is_null() {
        (*h).free_list = *(*h).entries_next.add(idx as usize);
    }
    (*h).timestamp = (*h).timestamp.wrapping_add(1);
    let bucket = (physx_hash_u64(key) & ((*h).hash_size - 1)) as usize;
    *(*h).entries_next.add(idx as usize) = *(*h).hash.add(bucket);
    *(*h).hash.add(bucket) = idx;
    *(*h).entries.add(idx as usize) = HashEntry {
        first: key,
        second: val,
    };
    true
}

unsafe fn hash_base_erase(h: *mut PsHashBase, key: u64) -> Option<HashEntry> {
    if (*h).entries_count == 0 || (*h).hash.is_null() || (*h).hash_size == 0 {
        return None;
    }
    let bucket = (physx_hash_u64(key) & ((*h).hash_size - 1)) as usize;
    let mut prev_slot = (*h).hash.add(bucket);
    let mut idx = *prev_slot;
    while idx != EOL && idx < (*h).entries_capacity {
        let entry = (*h).entries.add(idx as usize);
        if (*entry).first == key {
            let removed = *entry;
            *prev_slot = *(*h).entries_next.add(idx as usize);
            (*h).entries_count -= 1;
            let last_idx = (*h).entries_count;
            (*h).timestamp = (*h).timestamp.wrapping_add(1);
            if idx != last_idx {
                let moved = *(*h).entries.add(last_idx as usize);
                *(*h).entries.add(idx as usize) = moved;
                *(*h).entries_next.add(idx as usize) = *(*h).entries_next.add(last_idx as usize);
                let moved_bucket = (physx_hash_u64(moved.first) & ((*h).hash_size - 1)) as usize;
                let mut slot = (*h).hash.add(moved_bucket);
                while *slot != EOL && *slot != last_idx {
                    slot = (*h).entries_next.add(*slot as usize);
                }
                if *slot == last_idx {
                    *slot = idx;
                }
            }
            *(*h).entries_next.add(last_idx as usize) = (*h).free_list;
            (*h).free_list = last_idx;
            return Some(removed);
        }
        prev_slot = (*h).entries_next.add(idx as usize);
        idx = *prev_slot;
    }
    None
}

// ---------------------------------------------------------------------------
// PxCollection vtable (16 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn collection_add_collection(
    this: *mut CmCollection,
    other: *const CmCollection,
) {
    if this.is_null() || other.is_null() || this as *const _ == other {
        return;
    }
    let count = (*other).objects.entries_count as usize;
    for i in 0..count {
        let e = *(*other).objects.entries.add(i);
        collection_add_object(this, e.first as *mut c_void, e.second);
    }
}

unsafe extern "win64" fn collection_add_object(
    this: *mut CmCollection,
    object: *mut c_void,
    id: u64,
) {
    if this.is_null() || object.is_null() {
        return;
    }
    if id != 0 {
        hash_base_insert(&mut (*this).ids, id, object as u64);
    }
    hash_base_insert(&mut (*this).objects, object as u64, id);
}

unsafe extern "win64" fn collection_remove_collection(
    this: *mut CmCollection,
    other: *const CmCollection,
) {
    if this.is_null() || other.is_null() {
        return;
    }
    if this as *const _ == other {
        while (*this).objects.entries_count > 0 {
            let obj = (*(*this).objects.entries).first as *mut c_void;
            collection_remove_object(this, obj);
        }
        return;
    }
    let count = (*other).objects.entries_count as usize;
    for i in 0..count {
        let obj = (*(*other).objects.entries.add(i)).first as *mut c_void;
        collection_remove_object(this, obj);
    }
}

unsafe extern "win64" fn collection_remove_object(this: *mut CmCollection, object: *mut c_void) {
    if this.is_null() || object.is_null() {
        return;
    }
    if let Some(removed) = hash_base_erase(&mut (*this).objects, object as u64) {
        if removed.second != 0 {
            let _ = hash_base_erase(&mut (*this).ids, removed.second);
        }
    }
}

unsafe extern "win64" fn collection_contains(
    this: *const CmCollection,
    object: *const c_void,
) -> u8 {
    if this.is_null() || object.is_null() {
        return 0;
    }
    (!hash_base_find(&(*this).objects, object as u64).is_null()) as u8
}

unsafe extern "win64" fn collection_add_id(this: *mut CmCollection, object: *mut c_void, id: u64) {
    if this.is_null() || object.is_null() || id == 0 {
        return;
    }
    hash_base_insert(&mut (*this).ids, id, object as u64);
    hash_base_insert(&mut (*this).objects, object as u64, id);
}

unsafe extern "win64" fn collection_remove_id(this: *mut CmCollection, id: u64) {
    if this.is_null() || id == 0 {
        return;
    }
    if let Some(removed) = hash_base_erase(&mut (*this).ids, id) {
        let obj_entry = hash_base_find(&(*this).objects, removed.second);
        if !obj_entry.is_null() {
            (*obj_entry).second = 0;
        }
    }
}

unsafe extern "win64" fn collection_get_nb_objects(this: *const CmCollection) -> u32 {
    if this.is_null() {
        0
    } else {
        (*this).objects.entries_count
    }
}

unsafe extern "win64" fn collection_get_object(
    this: *const CmCollection,
    index: u32,
) -> *mut c_void {
    if this.is_null() || index >= (*this).objects.entries_count {
        return std::ptr::null_mut();
    }
    (*(*this).objects.entries.add(index as usize)).first as *mut c_void
}

unsafe extern "win64" fn collection_get_objects(
    this: *const CmCollection,
    user_buffer: *mut *mut c_void,
    buffer_size: u32,
    start_index: u32,
) -> u32 {
    if this.is_null() || user_buffer.is_null() || buffer_size == 0 {
        return 0;
    }
    let total = (*this).objects.entries_count;
    let mut dst = 0u32;
    let mut src = start_index;
    while src < total && dst < buffer_size {
        std::ptr::write_unaligned(
            user_buffer.add(dst as usize),
            (*(*this).objects.entries.add(src as usize)).first as *mut c_void,
        );
        src += 1;
        dst += 1;
    }
    dst
}

unsafe extern "win64" fn collection_find(this: *const CmCollection, id: u64) -> *mut c_void {
    if this.is_null() || id == 0 {
        return std::ptr::null_mut();
    }
    let e = hash_base_find(&(*this).ids, id);
    if e.is_null() {
        std::ptr::null_mut()
    } else {
        (*e).second as *mut c_void
    }
}

unsafe extern "win64" fn collection_get_nb_ids(this: *const CmCollection) -> u32 {
    if this.is_null() {
        0
    } else {
        (*this).ids.entries_count
    }
}

unsafe extern "win64" fn collection_get_ids(
    this: *const CmCollection,
    user_buffer: *mut u64,
    buffer_size: u32,
    start_index: u32,
) -> u32 {
    if this.is_null() || user_buffer.is_null() || buffer_size == 0 {
        return 0;
    }
    let total = (*this).ids.entries_count;
    let mut dst = 0u32;
    let mut src = start_index;
    while src < total && dst < buffer_size {
        std::ptr::write_unaligned(
            user_buffer.add(dst as usize),
            (*(*this).ids.entries.add(src as usize)).first,
        );
        src += 1;
        dst += 1;
    }
    dst
}

unsafe extern "win64" fn collection_get_id(
    this: *const CmCollection,
    object: *const c_void,
) -> u64 {
    if this.is_null() || object.is_null() {
        return 0;
    }
    let e = hash_base_find(&(*this).objects, object as u64);
    if e.is_null() {
        0
    } else {
        (*e).second
    }
}

unsafe extern "win64" fn collection_release(this: *mut CmCollection) {
    if !this.is_null() {
        collection_dtor(this, 1);
    }
}

unsafe extern "win64" fn collection_dtor(
    this: *mut CmCollection,
    flags: u32,
) -> *mut CmCollection {
    if !this.is_null() {
        if !(*this).ids.buffer.is_null() {
            allocator_deallocate(std::ptr::null_mut(), (*this).ids.buffer as *mut c_void);
            (*this).ids.buffer = std::ptr::null_mut();
        }
        if !(*this).objects.buffer.is_null() {
            allocator_deallocate(std::ptr::null_mut(), (*this).objects.buffer as *mut c_void);
            (*this).objects.buffer = std::ptr::null_mut();
        }
        if (flags & 1) != 0 {
            allocator_deallocate(std::ptr::null_mut(), this as *mut c_void);
        }
    }
    this
}

static COLLECTION_VTBL: [Ptr; 16] = [
    Ptr(collection_add_collection as *const ()),    // 0 (+0x00): add(PxCollection&)
    Ptr(collection_add_object as *const ()),        // 1 (+0x08): add(PxBase&, PxSerialObjectId)
    Ptr(collection_remove_collection as *const ()), // 2 (+0x10): remove(PxCollection&)
    Ptr(collection_remove_object as *const ()),     // 3 (+0x18): remove(PxBase&)
    Ptr(collection_contains as *const ()),          // 4 (+0x20): contains(PxBase&)
    Ptr(collection_add_id as *const ()),            // 5 (+0x28): addId(PxBase&, PxSerialObjectId)
    Ptr(collection_remove_id as *const ()),         // 6 (+0x30): removeId(PxSerialObjectId)
    Ptr(collection_get_nb_objects as *const ()),    // 7 (+0x38): getNbObjects()
    Ptr(collection_get_object as *const ()),        // 8 (+0x40): getObject(u32)
    Ptr(collection_get_objects as *const ()),       // 9 (+0x48): getObjects(PxBase**, u32, u32)
    Ptr(collection_find as *const ()),              // 10 (+0x50): find(PxSerialObjectId)
    Ptr(collection_get_nb_ids as *const ()),        // 11 (+0x58): getNbIds()
    Ptr(collection_get_ids as *const ()),           // 12 (+0x60): getIds(PxSerialObjectId*, u32, u32)
    Ptr(collection_get_id as *const ()),            // 13 (+0x68): getId(const PxBase&)
    Ptr(collection_release as *const ()),           // 14 (+0x70): release()
    Ptr(collection_dtor as *const ()),              // 15 (+0x78): ~PxCollection()
];

fn ensure_vtables_registered() {
    REGISTER_VTABLES.call_once(|| {
        for p in COLLECTION_VTBL.iter() {
            let addr = p.0 as usize;
            if addr != 0 {
                crate::register_native_va(addr as u64, addr);
            }
        }
    });
}

pub unsafe extern "win64" fn px_create_collection() -> *mut CmCollection {
    ensure_vtables_registered();
    let ptr = allocator_allocate(
        std::ptr::null_mut(),
        std::mem::size_of::<CmCollection>(),
        b"Collection\0".as_ptr(),
        b"CmCollection.cpp\0".as_ptr(),
        216,
    ) as *mut CmCollection;
    if !ptr.is_null() {
        (*ptr).vtbl = &COLLECTION_VTBL;
        hash_base_init(&mut (*ptr).ids, 64);
        hash_base_init(&mut (*ptr).objects, 64);
    }
    ptr
}

// ---------------------------------------------------------------------------
// PhysX 3.4 Geometry & Query Hit ABI structs (verified against PxGeometry*.h / PxQueryReport.h)
// ---------------------------------------------------------------------------

pub const PX_GEOM_SPHERE: i32 = 0;
pub const PX_GEOM_PLANE: i32 = 1;
pub const PX_GEOM_CAPSULE: i32 = 2;
pub const PX_GEOM_BOX: i32 = 3;
pub const PX_GEOM_CONVEX_MESH: i32 = 4;
pub const PX_GEOM_TRIANGLE_MESH: i32 = 5;
pub const PX_GEOM_HEIGHTFIELD: i32 = 6;

pub const PX_HIT_POSITION: u16 = 1 << 0;
pub const PX_HIT_NORMAL: u16 = 1 << 1;
pub const PX_HIT_DISTANCE: u16 = 1 << 2;
pub const PX_HIT_UV: u16 = 1 << 3;
pub const PX_HIT_ASSUME_NO_INITIAL_OVERLAP: u16 = 1 << 4;
pub const PX_HIT_MESH_MULTIPLE: u16 = 1 << 5;
pub const PX_HIT_MESH_ANY: u16 = 1 << 6;
pub const PX_HIT_MESH_BOTH_SIDES: u16 = 1 << 7;
pub const PX_HIT_PRECISE_SWEEP: u16 = 1 << 8;
pub const PX_HIT_MTD: u16 = 1 << 9;
pub const PX_HIT_FACE_INDEX: u16 = 1 << 10;

pub const PX_MESH_GEOM_TIGHT_BOUNDS: u8 = 1 << 0;
pub const PX_MESH_GEOM_DOUBLE_SIDED: u8 = 1 << 1;

pub const PX_TRIMESH_16_BIT_INDICES: u8 = 1 << 1;
pub const PX_TRIMESH_ADJACENCY_INFO: u8 = 1 << 2;

pub const PX_HEIGHTFIELD_HOLE: u8 = 0x7f;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxBounds3 {
    pub minimum: [f32; 3],
    pub maximum: [f32; 3],
}
const _: () = assert!(std::mem::size_of::<PxBounds3>() == 0x18);

impl PxBounds3 {
    const fn empty() -> Self {
        Self {
            minimum: [PX_MAX_BOUNDS_EXTENTS; 3],
            maximum: [-PX_MAX_BOUNDS_EXTENTS; 3],
        }
    }

    #[inline]
    fn from_point(p: [f32; 3]) -> Self {
        Self {
            minimum: p,
            maximum: p,
        }
    }

    #[inline]
    fn include(&mut self, p: [f32; 3]) {
        for i in 0..3 {
            if p[i] < self.minimum[i] {
                self.minimum[i] = p[i];
            }
            if p[i] > self.maximum[i] {
                self.maximum[i] = p[i];
            }
        }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.minimum[0] > self.maximum[0]
            || self.minimum[1] > self.maximum[1]
            || self.minimum[2] > self.maximum[2]
    }

    #[inline]
    fn overlaps(&self, other: &Self) -> bool {
        self.minimum[0] <= other.maximum[0]
            && self.maximum[0] >= other.minimum[0]
            && self.minimum[1] <= other.maximum[1]
            && self.maximum[1] >= other.minimum[1]
            && self.minimum[2] <= other.maximum[2]
            && self.maximum[2] >= other.minimum[2]
    }

    #[inline]
    fn expand(&self, margin: f32) -> Self {
        Self {
            minimum: [
                self.minimum[0] - margin,
                self.minimum[1] - margin,
                self.minimum[2] - margin,
            ],
            maximum: [
                self.maximum[0] + margin,
                self.maximum[1] + margin,
                self.maximum[2] + margin,
            ],
        }
    }

    #[inline]
    fn scale_inflation(&self, infl: f32) -> Self {
        if self.is_empty() || (infl - 1.0).abs() <= 1e-6 {
            return *self;
        }
        let mut min_pt = self.minimum;
        let mut max_pt = self.maximum;
        for i in 0..3 {
            let c = (max_pt[i] + min_pt[i]) * 0.5;
            let e = (max_pt[i] - min_pt[i]) * 0.5 * infl;
            min_pt[i] = c - e;
            max_pt[i] = c + e;
        }
        Self {
            minimum: min_pt,
            maximum: max_pt,
        }
    }

    #[inline]
    fn from_triangle(tri: [[f32; 3]; 3]) -> Self {
        let mut b = Self::from_point(tri[0]);
        b.include(tri[1]);
        b.include(tri[2]);
        b
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxTransform {
    pub q: [f32; 4], // +0x00..+0x10 (x, y, z, w)
    pub p: [f32; 3], // +0x10..+0x1c
}
const _: () = assert!(std::mem::size_of::<PxTransform>() == 0x1c);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxSphereGeometry {
    pub geom_type: i32, // +0x00 (= 0)
    pub radius: f32,    // +0x04
}
const _: () = assert!(std::mem::size_of::<PxSphereGeometry>() == 0x08);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxPlaneGeometry {
    pub geom_type: i32, // +0x00 (= 1)
}
const _: () = assert!(std::mem::size_of::<PxPlaneGeometry>() == 0x04);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxCapsuleGeometry {
    pub geom_type: i32,   // +0x00 (= 2)
    pub radius: f32,      // +0x04
    pub half_height: f32, // +0x08
}
const _: () = assert!(std::mem::size_of::<PxCapsuleGeometry>() == 0x0c);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxBoxGeometry {
    pub geom_type: i32,         // +0x00 (= 3)
    pub half_extents: [f32; 3], // +0x04
}
const _: () = assert!(std::mem::size_of::<PxBoxGeometry>() == 0x10);

/// Exact Win64 layout of `physx::PxMeshScale` (`PxMeshScale.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxMeshScale {
    pub scale: [f32; 3],    // +0x00
    pub rotation: [f32; 4], // +0x0c (x, y, z, w)
}
const _: () = assert!(std::mem::size_of::<PxMeshScale>() == 0x1c);

impl PxMeshScale {
    #[inline]
    fn sanitized_rot(self) -> [f32; 4] {
        let q = self.rotation;
        let l2 = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
        if l2 > 1e-6 && l2.is_finite() {
            let inv = 1.0 / l2.sqrt();
            [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
        } else {
            [0.0, 0.0, 0.0, 1.0]
        }
    }

    #[inline]
    fn has_negative_determinant(self) -> bool {
        (self.scale[0] * self.scale[1] * self.scale[2]) < 0.0
    }

    /// `M * v = R * diag(scale) * R^T * v` (`PxMeshScale::transform`).
    #[inline]
    fn transform(self, v: [f32; 3]) -> [f32; 3] {
        let q = self.sanitized_rot();
        let r = quat_rotate_inv(q, v);
        quat_rotate(
            q,
            [
                r[0] * self.scale[0],
                r[1] * self.scale[1],
                r[2] * self.scale[2],
            ],
        )
    }

    #[inline]
    fn to_world(self, pose: PxTransform, local: [f32; 3]) -> [f32; 3] {
        pose_transform(pose, self.transform(local))
    }

    /// Transforms a local-space half-space plane `(n · x + d <= 0)` into world space.
    /// Exact for arbitrary rotation, non-uniform scaling, and negative-determinant mirrors.
    fn transform_plane_to_world(self, pose: PxTransform, plane: [f32; 4]) -> Option<WorldPlane> {
        let [sx, sy, sz] = self.scale;
        if !sx.is_finite()
            || !sy.is_finite()
            || !sz.is_finite()
            || sx.abs() < 1e-12
            || sy.abs() < 1e-12
            || sz.abs() < 1e-12
        {
            return None;
        }
        let q = self.sanitized_rot();
        let n_loc = [plane[0], plane[1], plane[2]];
        let r = quat_rotate_inv(q, n_loc);
        let n_scaled = quat_rotate(q, [r[0] / sx, r[1] / sy, r[2] / sz]);
        let n_world_raw = quat_rotate(pose.q, n_scaled);
        let len = v3_len(n_world_raw);
        if len <= 1e-12 || !len.is_finite() {
            return None;
        }
        let inv_len = 1.0 / len;
        let n = v3_scale(n_world_raw, inv_len);
        let d = (plane[3] - v3_dot(n_world_raw, pose.p)) * inv_len;
        Some(WorldPlane { n, d })
    }
}

/// Exact Win64 MSVC layout of `physx::PxConvexMeshGeometry` (`PxConvexMeshGeometry.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxConvexMeshGeometry {
    pub geom_type: i32,         // +0x00 (= 4)
    pub scale: PxMeshScale,     // +0x04..+0x20
    pub convex_mesh: *const u8, // +0x20..+0x28
    pub mesh_flags: u8,         // +0x28
    pub _pad: [u8; 7],          // +0x29..+0x30
}
const _: () = assert!(std::mem::size_of::<PxConvexMeshGeometry>() == 0x30);
const _: () = assert!(std::mem::offset_of!(PxConvexMeshGeometry, convex_mesh) == 0x20);
const _: () = assert!(std::mem::offset_of!(PxConvexMeshGeometry, mesh_flags) == 0x28);

/// Exact Win64 MSVC layout of `physx::PxTriangleMeshGeometry` (`PxTriangleMeshGeometry.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxTriangleMeshGeometry {
    pub geom_type: i32,           // +0x00 (= 5)
    pub scale: PxMeshScale,       // +0x04..+0x20
    pub mesh_flags: u8,           // +0x20
    pub _pad: [u8; 7],            // +0x21..+0x28 (3B paddingFromFlags + 4B ptr align)
    pub triangle_mesh: *const u8, // +0x28..+0x30
}
const _: () = assert!(std::mem::size_of::<PxTriangleMeshGeometry>() == 0x30);
const _: () = assert!(std::mem::offset_of!(PxTriangleMeshGeometry, mesh_flags) == 0x20);
const _: () = assert!(std::mem::offset_of!(PxTriangleMeshGeometry, triangle_mesh) == 0x28);

/// Exact Win64 MSVC layout of `physx::PxHeightFieldGeometry` (`PxHeightFieldGeometry.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxHeightFieldGeometry {
    pub geom_type: i32,          // +0x00 (= 6)
    pub _pad0: u32,              // +0x04..+0x08 (ptr align)
    pub height_field: *const u8, // +0x08..+0x10
    pub height_scale: f32,       // +0x10..+0x14
    pub row_scale: f32,          // +0x14..+0x18
    pub column_scale: f32,       // +0x18..+0x1c
    pub height_field_flags: u8,  // +0x1c
    pub _pad1: [u8; 3],          // +0x1d..+0x20
}
const _: () = assert!(std::mem::size_of::<PxHeightFieldGeometry>() == 0x20);
const _: () = assert!(std::mem::offset_of!(PxHeightFieldGeometry, height_field) == 0x08);
const _: () = assert!(std::mem::offset_of!(PxHeightFieldGeometry, height_scale) == 0x10);
const _: () = assert!(std::mem::offset_of!(PxHeightFieldGeometry, row_scale) == 0x14);
const _: () = assert!(std::mem::offset_of!(PxHeightFieldGeometry, column_scale) == 0x18);
const _: () = assert!(std::mem::offset_of!(PxHeightFieldGeometry, height_field_flags) == 0x1c);

/// Exact 4-byte layout of `physx::PxHeightFieldSample` (`PxHeightFieldSample.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxHeightFieldSample {
    pub height: i16,         // +0x00
    pub material_index0: u8, // +0x02 (bit 7 = tessFlag, bits 0..6 = mat0; 0x7f = eHOLE)
    pub material_index1: u8, // +0x03 (bits 0..6 = mat1; 0x7f = eHOLE)
}
const _: () = assert!(std::mem::size_of::<PxHeightFieldSample>() == 4);

/// Exact Win64 MSVC layout of `physx::PxRaycastHit` (`PxQueryReport.h`).
///
/// MSVC does not reuse `PxQueryHit`'s 4-byte tail padding (`+0x14..+0x18`), placing
/// `PxLocationHit::flags` at `+0x18` and matching `PX_COMPILE_TIME_ASSERT(0 == (sizeof(PxRaycastHit) & 0x0f))`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxRaycastHit {
    pub actor: *mut c_void, // +0x00
    pub shape: *mut c_void, // +0x08
    pub face_index: u32,    // +0x10
    pub _base_pad: u32,     // +0x14
    pub flags: u16,         // +0x18
    pub _flags_pad: u16,    // +0x1a
    pub position: [f32; 3], // +0x1c
    pub normal: [f32; 3],   // +0x28
    pub distance: f32,      // +0x34
    pub u: f32,             // +0x38
    pub v: f32,             // +0x3c
}
const _: () = assert!(std::mem::size_of::<PxRaycastHit>() == 0x40);
const _: () = assert!(std::mem::offset_of!(PxRaycastHit, face_index) == 0x10);
const _: () = assert!(std::mem::offset_of!(PxRaycastHit, flags) == 0x18);
const _: () = assert!(std::mem::offset_of!(PxRaycastHit, position) == 0x1c);
const _: () = assert!(std::mem::offset_of!(PxRaycastHit, normal) == 0x28);
const _: () = assert!(std::mem::offset_of!(PxRaycastHit, distance) == 0x34);
const _: () = assert!(std::mem::offset_of!(PxRaycastHit, u) == 0x38);
const _: () = assert!(std::mem::offset_of!(PxRaycastHit, v) == 0x3c);

/// Exact Win64 MSVC layout of `physx::PxSweepHit` (`PxQueryReport.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PxSweepHit {
    pub actor: *mut c_void, // +0x00
    pub shape: *mut c_void, // +0x08
    pub face_index: u32,    // +0x10
    pub _base_pad: u32,     // +0x14
    pub flags: u16,         // +0x18
    pub _flags_pad: u16,    // +0x1a
    pub position: [f32; 3], // +0x1c
    pub normal: [f32; 3],   // +0x28
    pub distance: f32,      // +0x34
    pub pad_to_16: u32,     // +0x38
    pub _tail_pad: u32,     // +0x3c
}
const _: () = assert!(std::mem::size_of::<PxSweepHit>() == 0x40);
const _: () = assert!(std::mem::offset_of!(PxSweepHit, flags) == 0x18);
const _: () = assert!(std::mem::offset_of!(PxSweepHit, position) == 0x1c);
const _: () = assert!(std::mem::offset_of!(PxSweepHit, normal) == 0x28);
const _: () = assert!(std::mem::offset_of!(PxSweepHit, distance) == 0x34);

// ---------------------------------------------------------------------------
// Cooked Geometry Readers (`Gu::ConvexMesh`, `Gu::TriangleMesh`, `Gu::HeightField`)
// ---------------------------------------------------------------------------

#[inline]
fn valid_center_extents(c: [f32; 3], e: [f32; 3]) -> bool {
    c[0].is_finite()
        && c[1].is_finite()
        && c[2].is_finite()
        && e[0].is_finite()
        && e[1].is_finite()
        && e[2].is_finite()
        && e[0] >= 0.0
        && e[1] >= 0.0
        && e[2] >= 0.0
        && (e[0] > 0.0 || e[1] > 0.0 || e[2] > 0.0)
}

#[inline]
fn scaled_local_bounds_to_world(
    center: [f32; 3],
    extents: [f32; 3],
    scale: PxMeshScale,
    pose: PxTransform,
) -> PxBounds3 {
    let mut b = PxBounds3::empty();
    for &sx in &[-1.0f32, 1.0] {
        for &sy in &[-1.0f32, 1.0] {
            for &sz in &[-1.0f32, 1.0] {
                let corner = [
                    center[0] + sx * extents[0],
                    center[1] + sy * extents[1],
                    center[2] + sz * extents[2],
                ];
                b.include(scale.to_world(pose, corner));
            }
        }
    }
    b
}

/// Decoded read-only view over a PhysX 3.4 `Gu::ConvexMesh` (`0xa8` bytes, see `physx3_x64.rs`).
#[derive(Clone, Copy, Debug)]
struct ConvexMeshView {
    vertices: *const [f32; 3],
    nb_verts: usize,
    polygons: *const u8, // 20 bytes per `Gu::HullPolygonData`
    nb_polys: usize,
    index_buf: *const u8,
    index_buf_len: usize,
    local_center: [f32; 3],
    local_extents: [f32; 3],
}

impl ConvexMeshView {
    unsafe fn from_raw(mesh: *const u8) -> Option<Self> {
        if mesh.is_null() {
            return None;
        }
        let local_center = std::ptr::read_unaligned(mesh.add(0x20) as *const [f32; 3]);
        let local_extents = std::ptr::read_unaligned(mesh.add(0x2c) as *const [f32; 3]);
        let nb_edges = std::ptr::read_unaligned(mesh.add(0x44) as *const i16);
        let nb_verts = *mesh.add(0x46) as usize;
        let nb_polys = *mesh.add(0x47) as usize;
        let hull_data = std::ptr::read_unaligned(mesh.add(0x48) as *const *const u8);
        let nb_adj = (std::ptr::read_unaligned(mesh.add(0x68) as *const u32) & 0x7fff_ffff) as usize;

        let (vertices, polygons, index_buf, index_buf_len) = if !hull_data.is_null() && nb_verts > 0
        {
            let verts = hull_data.add(nb_polys * 20) as *const [f32; 3];
            let polys = if nb_polys > 0 {
                hull_data
            } else {
                std::ptr::null()
            };
            let edges_abs = (nb_edges as u16 & 0x7fff) as usize;
            let mut off = nb_verts * 15 + (edges_abs + nb_polys * 10) * 2;
            if nb_edges < 0 {
                off += edges_abs * 4;
            }
            let (ibuf, ilen) = if nb_polys > 0 && nb_adj > 0 {
                (hull_data.add(off), nb_adj)
            } else {
                (std::ptr::null(), 0)
            };
            (verts, polys, ibuf, ilen)
        } else {
            (std::ptr::null(), std::ptr::null(), std::ptr::null(), 0)
        };

        Some(Self {
            vertices,
            nb_verts,
            polygons,
            nb_polys,
            index_buf,
            index_buf_len,
            local_center,
            local_extents,
        })
    }

    #[inline]
    fn has_hull(&self) -> bool {
        !self.vertices.is_null() && self.nb_verts > 0
    }

    #[inline]
    fn has_local_bounds(&self) -> bool {
        valid_center_extents(self.local_center, self.local_extents)
    }

    #[inline]
    unsafe fn vertex(&self, idx: usize) -> [f32; 3] {
        std::ptr::read_unaligned(self.vertices.add(idx))
    }

    #[inline]
    unsafe fn world_vertex(&self, idx: usize, scale: PxMeshScale, pose: PxTransform) -> [f32; 3] {
        scale.to_world(pose, self.vertex(idx))
    }

    /// Reads `Gu::HullPolygonData`: `(plane[4], index_base, nb_verts)`.
    #[inline]
    unsafe fn polygon(&self, idx: usize) -> ([f32; 4], u16, u8) {
        let p = self.polygons.add(idx * 20);
        let plane = std::ptr::read_unaligned(p as *const [f32; 4]);
        let index_base = std::ptr::read_unaligned(p.add(0x10) as *const u16);
        let nb_verts = *p.add(0x12);
        (plane, index_base, nb_verts)
    }

    #[inline]
    unsafe fn poly_vert_index(&self, base: u16, k: usize) -> Option<usize> {
        let off = (base as usize) + k;
        if self.index_buf.is_null() || off >= self.index_buf_len {
            return None;
        }
        let idx = *self.index_buf.add(off) as usize;
        if idx < self.nb_verts {
            Some(idx)
        } else {
            None
        }
    }

    unsafe fn world_center(&self, scale: PxMeshScale, pose: PxTransform) -> [f32; 3] {
        if self.has_local_bounds() {
            scale.to_world(pose, self.local_center)
        } else if self.has_hull() {
            let mut sum = [0.0f32; 3];
            for i in 0..self.nb_verts {
                sum = v3_add(sum, self.world_vertex(i, scale, pose));
            }
            v3_scale(sum, 1.0 / (self.nb_verts as f32))
        } else {
            pose.p
        }
    }

    unsafe fn support(&self, scale: PxMeshScale, pose: PxTransform, dir: [f32; 3]) -> [f32; 3] {
        if !self.has_hull() {
            return pose.p;
        }
        let mut best = self.world_vertex(0, scale, pose);
        let mut best_d = v3_dot(best, dir);
        for i in 1..self.nb_verts {
            let v = self.world_vertex(i, scale, pose);
            let d = v3_dot(v, dir);
            if d > best_d {
                best_d = d;
                best = v;
            }
        }
        best
    }

    unsafe fn world_bounds(&self, scale: PxMeshScale, pose: PxTransform) -> Option<PxBounds3> {
        if self.has_hull() {
            let mut b = PxBounds3::from_point(self.world_vertex(0, scale, pose));
            for i in 1..self.nb_verts {
                b.include(self.world_vertex(i, scale, pose));
            }
            Some(b)
        } else if self.has_local_bounds() {
            Some(scaled_local_bounds_to_world(
                self.local_center,
                self.local_extents,
                scale,
                pose,
            ))
        } else {
            None
        }
    }
}

/// Decoded read-only view over a PhysX 3.4 `Gu::BV4TriangleMesh` / `Gu::RTreeTriangleMesh`.
#[derive(Clone, Copy, Debug)]
struct TriangleMeshView {
    vertices: *const [f32; 3],
    nb_verts: usize,
    triangles: *const u8,
    nb_tris: usize,
    is_16bit: bool,
    adjacencies: *const u32,
    local_center: [f32; 3],
    local_extents: [f32; 3],
}

impl TriangleMeshView {
    unsafe fn from_raw(mesh: *const u8) -> Option<Self> {
        if mesh.is_null() {
            return None;
        }
        let nb_verts = std::ptr::read_unaligned(mesh.add(0x20) as *const u32) as usize;
        let nb_tris = std::ptr::read_unaligned(mesh.add(0x24) as *const u32) as usize;
        let vertices = std::ptr::read_unaligned(mesh.add(0x28) as *const *const [f32; 3]);
        let triangles = std::ptr::read_unaligned(mesh.add(0x30) as *const *const u8);
        let local_center = std::ptr::read_unaligned(mesh.add(0x38) as *const [f32; 3]);
        let local_extents = std::ptr::read_unaligned(mesh.add(0x44) as *const [f32; 3]);
        let flags = *mesh.add(0x5c);
        let is_16bit = (flags & PX_TRIMESH_16_BIT_INDICES) != 0;
        let adjacencies = std::ptr::read_unaligned(mesh.add(0x70) as *const *const u32);
        Some(Self {
            vertices,
            nb_verts,
            triangles,
            nb_tris,
            is_16bit,
            adjacencies,
            local_center,
            local_extents,
        })
    }

    #[inline]
    fn has_mesh(&self) -> bool {
        !self.vertices.is_null()
            && !self.triangles.is_null()
            && self.nb_verts > 0
            && self.nb_tris > 0
    }

    #[inline]
    fn has_local_bounds(&self) -> bool {
        valid_center_extents(self.local_center, self.local_extents)
    }

    #[inline]
    unsafe fn raw_tri_indices(&self, tri_idx: usize) -> Option<[u32; 3]> {
        if tri_idx >= self.nb_tris || self.triangles.is_null() {
            return None;
        }
        let idx = if self.is_16bit {
            let p = self.triangles.add(tri_idx * 6) as *const [u16; 3];
            let [a, b, c] = std::ptr::read_unaligned(p);
            [a as u32, b as u32, c as u32]
        } else {
            let p = self.triangles.add(tri_idx * 12) as *const [u32; 3];
            std::ptr::read_unaligned(p)
        };
        if (idx[0] as usize) < self.nb_verts
            && (idx[1] as usize) < self.nb_verts
            && (idx[2] as usize) < self.nb_verts
        {
            Some(idx)
        } else {
            None
        }
    }

    #[inline]
    unsafe fn world_triangle(
        &self,
        tri_idx: usize,
        scale: PxMeshScale,
        pose: PxTransform,
    ) -> Option<([[f32; 3]; 3], [u32; 3])> {
        if !self.has_mesh() {
            return None;
        }
        let mut idx = self.raw_tri_indices(tri_idx)?;
        let v0 = scale.to_world(pose, std::ptr::read_unaligned(self.vertices.add(idx[0] as usize)));
        let v1 = scale.to_world(pose, std::ptr::read_unaligned(self.vertices.add(idx[1] as usize)));
        let v2 = scale.to_world(pose, std::ptr::read_unaligned(self.vertices.add(idx[2] as usize)));
        let mut verts = [v0, v1, v2];
        if scale.has_negative_determinant() {
            verts.swap(1, 2);
            idx.swap(1, 2);
        }
        Some((verts, idx))
    }

    unsafe fn world_bounds(
        &self,
        scale: PxMeshScale,
        pose: PxTransform,
        tight: bool,
    ) -> Option<PxBounds3> {
        if !self.vertices.is_null() && self.nb_verts > 0 && (tight || !self.has_local_bounds()) {
            let mut b = PxBounds3::from_point(scale.to_world(
                pose,
                std::ptr::read_unaligned(self.vertices),
            ));
            for i in 1..self.nb_verts {
                b.include(scale.to_world(pose, std::ptr::read_unaligned(self.vertices.add(i))));
            }
            Some(b)
        } else if self.has_local_bounds() {
            Some(scaled_local_bounds_to_world(
                self.local_center,
                self.local_extents,
                scale,
                pose,
            ))
        } else {
            None
        }
    }

    /// Returns triangle adjacency indices `[adj0, adj1, adj2]` for edges `(v0,v1)`, `(v1,v2)`, `(v2,v0)`,
    /// using precomputed `mAdjacencies` if present or scanning the mesh triangles otherwise.
    unsafe fn adjacency(&self, tri_idx: usize, out_indices: [u32; 3], flip: bool) -> [u32; 3] {
        if !self.adjacencies.is_null() && tri_idx < self.nb_tris {
            let p = self.adjacencies.add(tri_idx * 3) as *const [u32; 3];
            let mut adj = std::ptr::read_unaligned(p);
            if flip {
                adj.swap(0, 2);
            }
            return adj;
        }
        let edges = [
            (out_indices[0], out_indices[1]),
            (out_indices[1], out_indices[2]),
            (out_indices[2], out_indices[0]),
        ];
        let mut adj = [EOL; 3];
        let mut found = 0usize;
        for other in 0..self.nb_tris {
            if other == tri_idx {
                continue;
            }
            let Some([o0, o1, o2]) = self.raw_tri_indices(other) else {
                continue;
            };
            for k in 0..3 {
                if adj[k] != EOL {
                    continue;
                }
                let (ea, eb) = edges[k];
                if (o0 == ea || o1 == ea || o2 == ea) && (o0 == eb || o1 == eb || o2 == eb) {
                    adj[k] = other as u32;
                    found += 1;
                }
            }
            if found == 3 {
                break;
            }
        }
        adj
    }
}

/// Decoded read-only view over a PhysX 3.4 `Gu::HeightField` (`0x88` bytes, see `physx3_x64.rs`).
#[derive(Clone, Copy, Debug)]
struct HeightFieldView {
    rows: usize,
    cols: usize,
    samples: *const PxHeightFieldSample,
    thickness: f32,
    local_center: [f32; 3],
    local_extents: [f32; 3],
}

impl HeightFieldView {
    unsafe fn from_raw(hf: *const u8) -> Option<Self> {
        if hf.is_null() {
            return None;
        }
        let local_center = std::ptr::read_unaligned(hf.add(0x20) as *const [f32; 3]);
        let local_extents = std::ptr::read_unaligned(hf.add(0x2c) as *const [f32; 3]);
        let rows = std::ptr::read_unaligned(hf.add(0x38) as *const u32) as usize;
        let cols = std::ptr::read_unaligned(hf.add(0x3c) as *const u32) as usize;
        let samples = std::ptr::read_unaligned(hf.add(0x50) as *const *const PxHeightFieldSample);
        let thickness = std::ptr::read_unaligned(hf.add(0x58) as *const f32);
        let total = rows.checked_mul(cols)?;
        let sample_bytes = total.checked_mul(std::mem::size_of::<PxHeightFieldSample>())?;
        if sample_bytes > isize::MAX as usize || total > (u32::MAX as usize / 2) {
            return None;
        }
        Some(Self {
            rows,
            cols,
            samples,
            thickness,
            local_center,
            local_extents,
        })
    }

    #[inline]
    fn has_samples(&self) -> bool {
        !self.samples.is_null() && self.rows >= 2 && self.cols >= 2
    }

    #[inline]
    fn has_local_bounds(&self) -> bool {
        valid_center_extents(self.local_center, self.local_extents)
    }

    unsafe fn height_min_max(&self, height_scale: f32) -> Option<(f32, f32)> {
        if !self.has_samples() || !height_scale.is_finite() {
            return None;
        }
        let total = self.rows.checked_mul(self.cols)?;
        let mut min_h = i16::MAX;
        let mut max_h = i16::MIN;
        for i in 0..total {
            let h = std::ptr::read_unaligned(self.samples.add(i)).height;
            if h < min_h {
                min_h = h;
            }
            if h > max_h {
                max_h = h;
            }
        }
        let y0 = (min_h as f32) * height_scale;
        let y1 = (max_h as f32) * height_scale;
        Some((y0.min(y1), y0.max(y1)))
    }

    unsafe fn local_bounds(
        &self,
        height_scale: f32,
        row_scale: f32,
        col_scale: f32,
        include_thickness: bool,
    ) -> Option<PxBounds3> {
        if !height_scale.is_finite() || !row_scale.is_finite() || !col_scale.is_finite() {
            return None;
        }
        let (mut min_pt, mut max_pt) = if self.has_samples() {
            let (min_y, max_y) = self.height_min_max(height_scale)?;
            let x1 = ((self.rows - 1) as f32) * row_scale;
            let z1 = ((self.cols - 1) as f32) * col_scale;
            (
                [0.0f32.min(x1), min_y, 0.0f32.min(z1)],
                [0.0f32.max(x1), max_y, 0.0f32.max(z1)],
            )
        } else if self.has_local_bounds() {
            let x0 = (self.local_center[0] - self.local_extents[0]) * row_scale;
            let x1 = (self.local_center[0] + self.local_extents[0]) * row_scale;
            let y0 = (self.local_center[1] - self.local_extents[1]) * height_scale;
            let y1 = (self.local_center[1] + self.local_extents[1]) * height_scale;
            let z0 = (self.local_center[2] - self.local_extents[2]) * col_scale;
            let z1 = (self.local_center[2] + self.local_extents[2]) * col_scale;
            (
                [x0.min(x1), y0.min(y1), z0.min(z1)],
                [x0.max(x1), y0.max(y1), z0.max(z1)],
            )
        } else {
            return None;
        };

        if include_thickness && self.thickness.is_finite() {
            if self.thickness < 0.0 {
                min_pt[1] += self.thickness;
            } else if self.thickness > 0.0 {
                max_pt[1] += self.thickness;
            }
        }
        Some(PxBounds3 {
            minimum: min_pt,
            maximum: max_pt,
        })
    }

    unsafe fn world_bounds(
        &self,
        height_scale: f32,
        row_scale: f32,
        col_scale: f32,
        pose: PxTransform,
    ) -> Option<PxBounds3> {
        let lb = self.local_bounds(height_scale, row_scale, col_scale, true)?;
        let mut wb = PxBounds3::empty();
        for &x in &[lb.minimum[0], lb.maximum[0]] {
            for &y in &[lb.minimum[1], lb.maximum[1]] {
                for &z in &[lb.minimum[2], lb.maximum[2]] {
                    wb.include(pose_transform(pose, [x, y, z]));
                }
            }
        }
        Some(wb)
    }

    /// Extracts the two world-space triangles of cell `(r, c)` with their PhysX face indices,
    /// skipping any triangle tagged with `PX_HEIGHTFIELD_HOLE`.
    unsafe fn cell_triangles(
        &self,
        r: usize,
        c: usize,
        height_scale: f32,
        row_scale: f32,
        col_scale: f32,
        pose: PxTransform,
    ) -> (Option<(u32, [[f32; 3]; 3])>, Option<(u32, [[f32; 3]; 3])>) {
        let cell = r * self.cols + c;
        let s00 = std::ptr::read_unaligned(self.samples.add(cell));
        let hole0 = (s00.material_index0 & 0x7f) == PX_HEIGHTFIELD_HOLE;
        let hole1 = (s00.material_index1 & 0x7f) == PX_HEIGHTFIELD_HOLE;
        if hole0 && hole1 {
            return (None, None);
        }
        let s01 = std::ptr::read_unaligned(self.samples.add(cell + 1));
        let s10 = std::ptr::read_unaligned(self.samples.add(cell + self.cols));
        let s11 = std::ptr::read_unaligned(self.samples.add(cell + self.cols + 1));

        let x0 = (r as f32) * row_scale;
        let x1 = ((r + 1) as f32) * row_scale;
        let z0 = (c as f32) * col_scale;
        let z1 = ((c + 1) as f32) * col_scale;

        let v00 = pose_transform(pose, [x0, (s00.height as f32) * height_scale, z0]);
        let v01 = pose_transform(pose, [x0, (s01.height as f32) * height_scale, z1]);
        let v10 = pose_transform(pose, [x1, (s10.height as f32) * height_scale, z0]);
        let v11 = pose_transform(pose, [x1, (s11.height as f32) * height_scale, z1]);

        let tess = (s00.material_index0 & 0x80) != 0;
        let flip = (row_scale * col_scale) < 0.0;

        let tri0 = if hole0 {
            None
        } else {
            let mut t = if tess { [v00, v11, v10] } else { [v00, v01, v10] };
            if flip {
                t.swap(1, 2);
            }
            Some(((cell * 2) as u32, t))
        };
        let tri1 = if hole1 {
            None
        } else {
            let mut t = if tess { [v00, v01, v11] } else { [v01, v11, v10] };
            if flip {
                t.swap(1, 2);
            }
            Some(((cell * 2 + 1) as u32, t))
        };
        (tri0, tri1)
    }

    /// Maps a world-space AABB into the inclusive cell range `(r_min, r_max, c_min, c_max)`.
    fn cell_range_for_world_bounds(
        &self,
        world_b: PxBounds3,
        row_scale: f32,
        col_scale: f32,
        pose: PxTransform,
    ) -> Option<(usize, usize, usize, usize)> {
        if !self.has_samples()
            || !row_scale.is_finite()
            || !col_scale.is_finite()
            || row_scale.abs() < 1e-12
            || col_scale.abs() < 1e-12
            || world_b.is_empty()
        {
            return None;
        }
        let mut lb = PxBounds3::empty();
        for &x in &[world_b.minimum[0], world_b.maximum[0]] {
            for &y in &[world_b.minimum[1], world_b.maximum[1]] {
                for &z in &[world_b.minimum[2], world_b.maximum[2]] {
                    lb.include(pose_transform_inv(pose, [x, y, z]));
                }
            }
        }
        let rf0 = lb.minimum[0] / row_scale;
        let rf1 = lb.maximum[0] / row_scale;
        let cf0 = lb.minimum[2] / col_scale;
        let cf1 = lb.maximum[2] / col_scale;

        let max_r = (self.rows - 2) as i64;
        let max_c = (self.cols - 2) as i64;
        let r_lo = (rf0.min(rf1).floor() as i64).max(0);
        let r_hi = (rf0.max(rf1).floor() as i64).min(max_r);
        let c_lo = (cf0.min(cf1).floor() as i64).max(0);
        let c_hi = (cf0.max(cf1).floor() as i64).min(max_c);
        if r_lo > r_hi || c_lo > c_hi {
            return None;
        }
        Some((r_lo as usize, r_hi as usize, c_lo as usize, c_hi as usize))
    }
}

// ---------------------------------------------------------------------------
// 3D Geometry Representation & Math Helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum AnalyticGeom {
    Sphere { radius: f32 },
    Plane,
    Capsule { radius: f32, half_height: f32 },
    Box { half_extents: [f32; 3] },
}

impl AnalyticGeom {
    fn type_ord(self) -> i32 {
        match self {
            AnalyticGeom::Sphere { .. } => PX_GEOM_SPHERE,
            AnalyticGeom::Plane => PX_GEOM_PLANE,
            AnalyticGeom::Capsule { .. } => PX_GEOM_CAPSULE,
            AnalyticGeom::Box { .. } => PX_GEOM_BOX,
        }
    }
}

/// Bounded convex primitive usable as a sweep/overlap query shape (`Sphere`, `Capsule`, `Box`, `ConvexMesh`).
#[derive(Clone, Copy, Debug)]
enum ConvexGeom {
    Sphere {
        radius: f32,
    },
    Capsule {
        radius: f32,
        half_height: f32,
    },
    Box {
        half_extents: [f32; 3],
    },
    ConvexMesh {
        view: ConvexMeshView,
        scale: PxMeshScale,
    },
}

#[derive(Clone, Copy, Debug)]
enum Geom {
    Sphere {
        radius: f32,
    },
    Plane,
    Capsule {
        radius: f32,
        half_height: f32,
    },
    Box {
        half_extents: [f32; 3],
    },
    ConvexMesh {
        view: ConvexMeshView,
        scale: PxMeshScale,
    },
    TriangleMesh {
        view: TriangleMeshView,
        scale: PxMeshScale,
        mesh_flags: u8,
    },
    HeightField {
        view: HeightFieldView,
        height_scale: f32,
        row_scale: f32,
        column_scale: f32,
        flags: u8,
    },
}

impl Geom {
    fn type_ord(self) -> i32 {
        match self {
            Geom::Sphere { .. } => PX_GEOM_SPHERE,
            Geom::Plane => PX_GEOM_PLANE,
            Geom::Capsule { .. } => PX_GEOM_CAPSULE,
            Geom::Box { .. } => PX_GEOM_BOX,
            Geom::ConvexMesh { .. } => PX_GEOM_CONVEX_MESH,
            Geom::TriangleMesh { .. } => PX_GEOM_TRIANGLE_MESH,
            Geom::HeightField { .. } => PX_GEOM_HEIGHTFIELD,
        }
    }

    fn as_analytic(self) -> Option<AnalyticGeom> {
        match self {
            Geom::Sphere { radius } => Some(AnalyticGeom::Sphere { radius }),
            Geom::Plane => Some(AnalyticGeom::Plane),
            Geom::Capsule {
                radius,
                half_height,
            } => Some(AnalyticGeom::Capsule {
                radius,
                half_height,
            }),
            Geom::Box { half_extents } => Some(AnalyticGeom::Box { half_extents }),
            _ => None,
        }
    }

    fn as_convex(self) -> Option<ConvexGeom> {
        match self {
            Geom::Sphere { radius } => Some(ConvexGeom::Sphere { radius }),
            Geom::Capsule {
                radius,
                half_height,
            } => Some(ConvexGeom::Capsule {
                radius,
                half_height,
            }),
            Geom::Box { half_extents } => Some(ConvexGeom::Box { half_extents }),
            Geom::ConvexMesh { view, scale } if view.has_hull() => {
                Some(ConvexGeom::ConvexMesh { view, scale })
            }
            _ => None,
        }
    }
}

unsafe fn read_geometry(geom: *const c_void) -> Option<Geom> {
    if geom.is_null() {
        return None;
    }
    let gtype = std::ptr::read_unaligned(geom as *const i32);
    let base = geom as *const u8;
    match gtype {
        PX_GEOM_SPHERE => {
            let radius = std::ptr::read_unaligned(base.add(4) as *const f32);
            Some(Geom::Sphere { radius })
        }
        PX_GEOM_PLANE => Some(Geom::Plane),
        PX_GEOM_CAPSULE => {
            let radius = std::ptr::read_unaligned(base.add(4) as *const f32);
            let half_height = std::ptr::read_unaligned(base.add(8) as *const f32);
            Some(Geom::Capsule {
                radius,
                half_height,
            })
        }
        PX_GEOM_BOX => {
            let half_extents = std::ptr::read_unaligned(base.add(4) as *const [f32; 3]);
            Some(Geom::Box { half_extents })
        }
        PX_GEOM_CONVEX_MESH => {
            let g = std::ptr::read_unaligned(base as *const PxConvexMeshGeometry);
            let view = ConvexMeshView::from_raw(g.convex_mesh)?;
            Some(Geom::ConvexMesh {
                view,
                scale: g.scale,
            })
        }
        PX_GEOM_TRIANGLE_MESH => {
            let g = std::ptr::read_unaligned(base as *const PxTriangleMeshGeometry);
            let view = TriangleMeshView::from_raw(g.triangle_mesh)?;
            Some(Geom::TriangleMesh {
                view,
                scale: g.scale,
                mesh_flags: g.mesh_flags,
            })
        }
        PX_GEOM_HEIGHTFIELD => {
            let g = std::ptr::read_unaligned(base as *const PxHeightFieldGeometry);
            let view = HeightFieldView::from_raw(g.height_field)?;
            Some(Geom::HeightField {
                view,
                height_scale: g.height_scale,
                row_scale: g.row_scale,
                column_scale: g.column_scale,
                flags: g.height_field_flags,
            })
        }
        _ => None,
    }
}

unsafe fn read_pose(pose: *const PxTransform) -> PxTransform {
    if pose.is_null() {
        PxTransform {
            q: [0.0, 0.0, 0.0, 1.0],
            p: [0.0, 0.0, 0.0],
        }
    } else {
        std::ptr::read_unaligned(pose)
    }
}

#[inline]
fn v3_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn v3_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn v3_neg(a: [f32; 3]) -> [f32; 3] {
    [-a[0], -a[1], -a[2]]
}

#[inline]
fn v3_scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn v3_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn v3_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn v3_len_sq(a: [f32; 3]) -> f32 {
    v3_dot(a, a)
}

#[inline]
fn v3_len(a: [f32; 3]) -> f32 {
    v3_len_sq(a).sqrt()
}

#[inline]
fn v3_norm_or(a: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let l2 = v3_len_sq(a);
    if l2 > 1e-12 {
        v3_scale(a, 1.0 / l2.sqrt())
    } else {
        fallback
    }
}

#[inline]
fn quat_basis(q: [f32; 4]) -> [[f32; 3]; 3] {
    let [x, y, z, w] = q;
    let x2 = x + x;
    let y2 = y + y;
    let z2 = z + z;
    let xx = x2 * x;
    let yy = y2 * y;
    let zz = z2 * z;
    let xy = x2 * y;
    let xz = x2 * z;
    let xw = x2 * w;
    let yz = y2 * z;
    let yw = y2 * w;
    let zw = z2 * w;
    [
        [1.0 - yy - zz, xy + zw, xz - yw],
        [xy - zw, 1.0 - xx - zz, yz + xw],
        [xz + yw, yz - xw, 1.0 - xx - yy],
    ]
}

#[inline]
fn quat_rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let b = quat_basis(q);
    [
        b[0][0] * v[0] + b[1][0] * v[1] + b[2][0] * v[2],
        b[0][1] * v[0] + b[1][1] * v[1] + b[2][1] * v[2],
        b[0][2] * v[0] + b[1][2] * v[1] + b[2][2] * v[2],
    ]
}

#[inline]
fn quat_rotate_inv(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let b = quat_basis(q);
    [v3_dot(b[0], v), v3_dot(b[1], v), v3_dot(b[2], v)]
}

#[inline]
fn pose_transform(pose: PxTransform, local: [f32; 3]) -> [f32; 3] {
    v3_add(quat_rotate(pose.q, local), pose.p)
}

#[inline]
fn pose_transform_inv(pose: PxTransform, world: [f32; 3]) -> [f32; 3] {
    quat_rotate_inv(pose.q, v3_sub(world, pose.p))
}

#[derive(Clone, Copy)]
struct WorldPlane {
    n: [f32; 3],
    d: f32,
}

impl WorldPlane {
    #[inline]
    fn from_pose(pose: PxTransform) -> Self {
        let n = v3_norm_or(quat_basis(pose.q)[0], [1.0, 0.0, 0.0]);
        Self {
            n,
            d: -v3_dot(pose.p, n),
        }
    }

    #[inline]
    fn distance(self, pt: [f32; 3]) -> f32 {
        v3_dot(pt, self.n) + self.d
    }
}

#[inline]
fn capsule_segment(pose: PxTransform, half_height: f32) -> ([f32; 3], [f32; 3]) {
    let axis = v3_scale(quat_basis(pose.q)[0], half_height);
    (v3_add(pose.p, axis), v3_sub(pose.p, axis))
}

#[inline]
fn obb_projected_radius(axes: &[[f32; 3]; 3], he: [f32; 3], dir: [f32; 3]) -> f32 {
    v3_dot(axes[0], dir).abs() * he[0]
        + v3_dot(axes[1], dir).abs() * he[1]
        + v3_dot(axes[2], dir).abs() * he[2]
}

#[inline]
fn obb_corners(pose: PxTransform, he: [f32; 3]) -> [[f32; 3]; 8] {
    let b = quat_basis(pose.q);
    let ax = v3_scale(b[0], he[0]);
    let ay = v3_scale(b[1], he[1]);
    let az = v3_scale(b[2], he[2]);
    let mut pts = [[0.0f32; 3]; 8];
    let mut i = 0usize;
    for &sx in &[-1.0f32, 1.0] {
        for &sy in &[-1.0f32, 1.0] {
            for &sz in &[-1.0f32, 1.0] {
                pts[i] = v3_add(
                    pose.p,
                    v3_add(
                        v3_add(v3_scale(ax, sx), v3_scale(ay, sy)),
                        v3_scale(az, sz),
                    ),
                );
                i += 1;
            }
        }
    }
    pts
}

/// Squared distance from `point` to segment `[p0, p1]`, plus parameter `t in [0, 1]` and closest point.
fn dist_point_segment_sq(p0: [f32; 3], p1: [f32; 3], point: [f32; 3]) -> (f32, f32, [f32; 3]) {
    let dir = v3_sub(p1, p0);
    let diff = v3_sub(point, p0);
    let sqr_len = v3_len_sq(dir);
    let t = if sqr_len <= 1e-12 {
        0.0
    } else {
        (v3_dot(diff, dir) / sqr_len).clamp(0.0, 1.0)
    };
    let closest = v3_add(p0, v3_scale(dir, t));
    (v3_len_sq(v3_sub(point, closest)), t, closest)
}

/// Squared distance from `point` to OBB `(pose, he)`, plus closest point in box-local space.
fn dist_point_obb_sq(point: [f32; 3], pose: PxTransform, he: [f32; 3]) -> (f32, [f32; 3]) {
    let local = pose_transform_inv(pose, point);
    let mut clamped = local;
    let mut sq = 0.0f32;
    for i in 0..3 {
        if clamped[i] < -he[i] {
            let d = clamped[i] + he[i];
            sq += d * d;
            clamped[i] = -he[i];
        } else if clamped[i] > he[i] {
            let d = clamped[i] - he[i];
            sq += d * d;
            clamped[i] = he[i];
        }
    }
    (sq, clamped)
}

/// Exact analytical squared distance and closest points between segments `[p1, q1]` and `[p2, q2]`.
fn dist_segment_segment_sq(
    p1: [f32; 3],
    q1: [f32; 3],
    p2: [f32; 3],
    q2: [f32; 3],
) -> (f32, [f32; 3], [f32; 3]) {
    let d1 = v3_sub(q1, p1);
    let d2 = v3_sub(q2, p2);
    let r = v3_sub(p1, p2);
    let a = v3_dot(d1, d1);
    let e = v3_dot(d2, d2);
    let f = v3_dot(d2, r);

    let (s, t) = if a <= 1e-12 && e <= 1e-12 {
        (0.0, 0.0)
    } else if a <= 1e-12 {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = v3_dot(d1, r);
        if e <= 1e-12 {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = v3_dot(d1, d2);
            let denom = a * e - b * b;
            let mut s = if denom.abs() > 1e-12 {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s, t)
        }
    };

    let c1 = v3_add(p1, v3_scale(d1, s));
    let c2 = v3_add(p2, v3_scale(d2, t));
    (v3_len_sq(v3_sub(c1, c2)), c1, c2)
}

/// Exact analytical squared distance between world segment `[p0, p1]` and OBB `(pose, he)`.
///
/// Exploits the fact that `f(t) = dist_point_aabb_sq(a + t*d, he)` is piecewise quadratic on
/// `[0, 1]` with breakpoints strictly where `a[k] + t*d[k] == ±he[k]` (at most 6 breakpoints).
fn dist_segment_obb_sq(
    p0: [f32; 3],
    p1: [f32; 3],
    pose: PxTransform,
    he: [f32; 3],
) -> (f32, [f32; 3], [f32; 3]) {
    let a = pose_transform_inv(pose, p0);
    let b = pose_transform_inv(pose, p1);
    let d = v3_sub(b, a);

    // Collect breakpoints in [0, 1].
    let mut cuts = [0.0f32; 8];
    cuts[0] = 0.0;
    cuts[1] = 1.0;
    let mut n = 2usize;
    for k in 0..3 {
        if d[k].abs() > 1e-12 {
            for &bound in &[-he[k], he[k]] {
                let t = (bound - a[k]) / d[k];
                if t > 0.0 && t < 1.0 && n < 8 {
                    cuts[n] = t;
                    n += 1;
                }
            }
        }
    }
    cuts[..n].sort_by(|x, y| x.total_cmp(y));

    let eval_at = |t: f32| -> (f32, [f32; 3], [f32; 3]) {
        let p = v3_add(a, v3_scale(d, t));
        let mut clamped = p;
        let mut sq = 0.0f32;
        for k in 0..3 {
            if clamped[k] < -he[k] {
                let diff = clamped[k] + he[k];
                sq += diff * diff;
                clamped[k] = -he[k];
            } else if clamped[k] > he[k] {
                let diff = clamped[k] - he[k];
                sq += diff * diff;
                clamped[k] = he[k];
            }
        }
        (sq, p, clamped)
    };

    let (mut best_sq, mut best_seg_l, mut best_box_l) = eval_at(0.0);
    for i in 0..(n - 1) {
        let t0 = cuts[i];
        let t1 = cuts[i + 1];
        if t1 - t0 <= 1e-12 {
            continue;
        }
        let tm = 0.5 * (t0 + t1);
        let pm = v3_add(a, v3_scale(d, tm));
        let mut qa = 0.0f32;
        let mut qb = 0.0f32;
        for k in 0..3 {
            let ck = if pm[k] < -he[k] {
                -he[k]
            } else if pm[k] > he[k] {
                he[k]
            } else {
                continue;
            };
            qa += d[k] * d[k];
            qb += (a[k] - ck) * d[k];
        }
        let cand_ts = if qa > 1e-12 {
            [t0, (-qb / qa).clamp(t0, t1), t1]
        } else {
            [t0, tm, t1]
        };
        for t in cand_ts {
            let (sq, sp, bp) = eval_at(t);
            if sq < best_sq {
                best_sq = sq;
                best_seg_l = sp;
                best_box_l = bp;
            }
        }
    }

    (
        best_sq,
        pose_transform(pose, best_seg_l),
        pose_transform(pose, best_box_l),
    )
}

// ---------------------------------------------------------------------------
// Analytic Raycast Helpers (matching GuRaycastTests.cpp)
// ---------------------------------------------------------------------------

fn ray_sphere(
    origin: [f32; 3],
    dir: [f32; 3],
    max_dist: f32,
    center: [f32; 3],
    radius: f32,
) -> Option<(f32, [f32; 3])> {
    let offset = v3_sub(center, origin);
    let off2 = v3_len_sq(offset);
    let r2 = radius * radius;
    if off2 <= r2 {
        return Some((0.0, origin));
    }
    let ray_dist = v3_dot(dir, offset);
    if ray_dist <= 0.0 || (ray_dist - max_dist) > radius {
        return None;
    }
    let disc = r2 - (off2 - ray_dist * ray_dist);
    if disc < 0.0 {
        return None;
    }
    let t = (ray_dist - disc.sqrt()).max(0.0);
    if t > max_dist {
        return None;
    }
    Some((t, v3_add(origin, v3_scale(dir, t))))
}

/// Matches PhysX `Gu::rayAABBIntersect2` (`GuIntersectionRayBox.cpp`).
/// Returns `Some((t, local_impact, hit_axis_0_1_2))` where `t == 0.0` indicates origin inside box.
fn ray_aabb(
    min_b: [f32; 3],
    max_b: [f32; 3],
    origin: [f32; 3],
    dir: [f32; 3],
) -> Option<(f32, [f32; 3], usize)> {
    const EPS: f32 = 1e-5;
    let mut inside = true;
    let mut max_t = [-1.0f32; 3];
    let mut coord = [0.0f32; 3];

    for i in 0..3 {
        if origin[i] < min_b[i] {
            coord[i] = min_b[i];
            inside = false;
            if dir[i] != 0.0 {
                max_t[i] = (min_b[i] - origin[i]) / dir[i];
            }
        } else if origin[i] > max_b[i] {
            coord[i] = max_b[i];
            inside = false;
            if dir[i] != 0.0 {
                max_t[i] = (max_b[i] - origin[i]) / dir[i];
            }
        }
    }

    if inside {
        return Some((0.0, origin, 0));
    }

    let mut which = 0usize;
    if max_t[1] > max_t[which] {
        which = 1;
    }
    if max_t[2] > max_t[which] {
        which = 2;
    }
    let t = max_t[which];
    if t < 0.0 {
        return None;
    }

    for i in 0..3 {
        if i != which {
            coord[i] = origin[i] + t * dir[i];
            if coord[i] < min_b[i] - EPS || coord[i] > max_b[i] + EPS {
                return None;
            }
        }
    }
    Some((t, coord, which))
}

/// Ray vs finite capsule `(p0, p1, radius)`. Returns smallest `t in [0, max_dist]`.
fn ray_capsule(
    origin: [f32; 3],
    dir: [f32; 3],
    max_dist: f32,
    p0: [f32; 3],
    p1: [f32; 3],
    radius: f32,
) -> Option<f32> {
    let (start_d2, _, _) = dist_point_segment_sq(p0, p1, origin);
    if start_d2 <= radius * radius {
        return Some(0.0);
    }

    let axis = v3_sub(p1, p0);
    let axis_len = v3_len(axis);
    if axis_len <= 1e-6 {
        return ray_sphere(origin, dir, max_dist, p0, radius).map(|(t, _)| t);
    }
    let w = v3_scale(axis, 1.0 / axis_len);

    // Build orthonormal basis (u, v, w) around capsule axis.
    let u = if w[0].abs() >= w[1].abs() {
        let inv = 1.0 / (w[0] * w[0] + w[2] * w[2]).sqrt();
        [-w[2] * inv, 0.0, w[0] * inv]
    } else {
        let inv = 1.0 / (w[1] * w[1] + w[2] * w[2]).sqrt();
        [0.0, w[2] * inv, -w[1] * inv]
    };
    let v = v3_norm_or(v3_cross(w, u), [0.0, 1.0, 0.0]);

    let d = [v3_dot(u, dir), v3_dot(v, dir), v3_dot(w, dir)];
    let diff = v3_sub(origin, p0);
    let p = [v3_dot(u, diff), v3_dot(v, diff), v3_dot(w, diff)];
    let r2 = radius * radius;

    let mut best_t: Option<f32> = None;
    let mut consider = |t: f32| {
        if t >= 0.0 && t <= max_dist && best_t.map_or(true, |b| t < b) {
            best_t = Some(t);
        }
    };

    // Infinite cylinder wall: (p.x + t*d.x)^2 + (p.y + t*d.y)^2 = r^2, z in [0, axis_len].
    let qa = d[0] * d[0] + d[1] * d[1];
    let qb = p[0] * d[0] + p[1] * d[1];
    let qc = p[0] * p[0] + p[1] * p[1] - r2;
    if qa > 1e-12 {
        let disc = qb * qb - qa * qc;
        if disc >= 0.0 {
            let root = disc.sqrt();
            let inv_a = 1.0 / qa;
            for t in [(-qb - root) * inv_a, (-qb + root) * inv_a] {
                let z = p[2] + t * d[2];
                if z >= -1e-4 && z <= axis_len + 1e-4 {
                    consider(t);
                }
            }
        }
    }

    // Endcap hemispheres at p0 and p1.
    if let Some((t, _)) = ray_sphere(origin, dir, max_dist, p0, radius) {
        consider(t);
    }
    if let Some((t, _)) = ray_sphere(origin, dir, max_dist, p1, radius) {
        consider(t);
    }

    best_t
}

// ---------------------------------------------------------------------------
// Analytic Overlap & MTD Helpers (matching GuOverlapTests.cpp & GuMTD.cpp)
// ---------------------------------------------------------------------------

#[inline]
fn project_obb(axes: &[[f32; 3]; 3], center: [f32; 3], he: [f32; 3], axis: [f32; 3]) -> (f32, f32) {
    let c = v3_dot(center, axis);
    let r = obb_projected_radius(axes, he, axis);
    (c - r, c + r)
}

fn overlap_obb_obb(
    pose0: PxTransform,
    e0: [f32; 3],
    pose1: PxTransform,
    e1: [f32; 3],
) -> bool {
    let r0 = quat_basis(pose0.q);
    let r1 = quat_basis(pose1.q);
    let v = v3_sub(pose1.p, pose0.p);
    let t_vec = [v3_dot(v, r0[0]), v3_dot(v, r0[1]), v3_dot(v, r0[2])];

    let mut rm = [[0.0f32; 3]; 3];
    let mut fr = [[0.0f32; 3]; 3];
    for i in 0..3 {
        for k in 0..3 {
            rm[i][k] = v3_dot(r0[i], r1[k]);
            fr[i][k] = 1e-6 + rm[i][k].abs();
        }
    }

    for i in 0..3 {
        let ra = e0[i];
        let rb = e1[0] * fr[i][0] + e1[1] * fr[i][1] + e1[2] * fr[i][2];
        if t_vec[i].abs() > ra + rb {
            return false;
        }
    }
    for k in 0..3 {
        let ra = e0[0] * fr[0][k] + e0[1] * fr[1][k] + e0[2] * fr[2][k];
        let rb = e1[k];
        let t = (t_vec[0] * rm[0][k] + t_vec[1] * rm[1][k] + t_vec[2] * rm[2][k]).abs();
        if t > ra + rb {
            return false;
        }
    }

    // 9 edge cross-product axes A_i x B_k.
    for i in 0..3 {
        let i1 = (i + 1) % 3;
        let i2 = (i + 2) % 3;
        for k in 0..3 {
            let k1 = (k + 1) % 3;
            let k2 = (k + 2) % 3;
            let ra = e0[i1] * fr[i2][k] + e0[i2] * fr[i1][k];
            let rb = e1[k1] * fr[i][k2] + e1[k2] * fr[i][k1];
            let t = (t_vec[i2] * rm[i1][k] - t_vec[i1] * rm[i2][k]).abs();
            if t > ra + rb {
                return false;
            }
        }
    }
    true
}

fn overlap_analytic(
    g0: AnalyticGeom,
    p0: PxTransform,
    g1: AnalyticGeom,
    p1: PxTransform,
) -> bool {
    if g0.type_ord() > g1.type_ord() {
        return overlap_analytic(g1, p1, g0, p0);
    }
    match (g0, g1) {
        (AnalyticGeom::Sphere { radius: r0 }, AnalyticGeom::Sphere { radius: r1 }) => {
            let r = r0 + r1;
            v3_len_sq(v3_sub(p1.p, p0.p)) <= r * r
        }
        (AnalyticGeom::Sphere { radius }, AnalyticGeom::Plane) => {
            WorldPlane::from_pose(p1).distance(p0.p) <= radius
        }
        (
            AnalyticGeom::Sphere { radius: r0 },
            AnalyticGeom::Capsule {
                radius: r1,
                half_height,
            },
        ) => {
            let (c0, c1) = capsule_segment(p1, half_height);
            let (d2, _, _) = dist_point_segment_sq(c0, c1, p0.p);
            let r = r0 + r1;
            d2 <= r * r
        }
        (AnalyticGeom::Sphere { radius }, AnalyticGeom::Box { half_extents }) => {
            let (d2, _) = dist_point_obb_sq(p0.p, p1, half_extents);
            d2 <= radius * radius
        }
        (AnalyticGeom::Plane, AnalyticGeom::Plane) => false,
        (
            AnalyticGeom::Plane,
            AnalyticGeom::Capsule {
                radius,
                half_height,
            },
        ) => {
            let pl = WorldPlane::from_pose(p0);
            let (c0, c1) = capsule_segment(p1, half_height);
            pl.distance(c0) <= radius || pl.distance(c1) <= radius
        }
        (AnalyticGeom::Plane, AnalyticGeom::Box { half_extents }) => {
            let pl = WorldPlane::from_pose(p0);
            let axes = quat_basis(p1.q);
            pl.distance(p1.p) <= obb_projected_radius(&axes, half_extents, pl.n)
        }
        (
            AnalyticGeom::Capsule {
                radius: r0,
                half_height: h0,
            },
            AnalyticGeom::Capsule {
                radius: r1,
                half_height: h1,
            },
        ) => {
            let (a0, a1) = capsule_segment(p0, h0);
            let (b0, b1) = capsule_segment(p1, h1);
            let (d2, _, _) = dist_segment_segment_sq(a0, a1, b0, b1);
            let r = r0 + r1;
            d2 <= r * r
        }
        (
            AnalyticGeom::Capsule {
                radius,
                half_height,
            },
            AnalyticGeom::Box { half_extents },
        ) => {
            let (a0, a1) = capsule_segment(p0, half_height);
            let (d2, _, _) = dist_segment_obb_sq(a0, a1, p1, half_extents);
            d2 <= radius * radius
        }
        (
            AnalyticGeom::Box { half_extents: e0 },
            AnalyticGeom::Box { half_extents: e1 },
        ) => overlap_obb_obb(p0, e0, p1, e1),
        _ => false,
    }
}

/// Computes `(mtd_direction, depth)` pushing `g0` out of `g1` (matches `GuMTD.cpp`).
fn compute_penetration_analytic(
    g0: AnalyticGeom,
    p0: PxTransform,
    g1: AnalyticGeom,
    p1: PxTransform,
) -> Option<([f32; 3], f32)> {
    if g0.type_ord() > g1.type_ord() {
        let (dir, depth) = compute_penetration_analytic(g1, p1, g0, p0)?;
        return Some((v3_neg(dir), depth));
    }

    match (g0, g1) {
        (AnalyticGeom::Sphere { radius: r0 }, AnalyticGeom::Sphere { radius: r1 }) => {
            let delta = v3_sub(p0.p, p1.p);
            let d2 = v3_len_sq(delta);
            let rsum = r0 + r1;
            if d2 > rsum * rsum {
                return None;
            }
            let d = d2.sqrt();
            let dir = v3_norm_or(delta, [1.0, 0.0, 0.0]);
            Some((dir, (rsum - d).max(0.0)))
        }
        (AnalyticGeom::Sphere { radius }, AnalyticGeom::Plane) => {
            let pl = WorldPlane::from_pose(p1);
            let d = pl.distance(p0.p);
            if d > radius {
                return None;
            }
            Some((pl.n, (radius - d).max(0.0)))
        }
        (
            AnalyticGeom::Sphere { radius: r0 },
            AnalyticGeom::Capsule {
                radius: r1,
                half_height,
            },
        ) => {
            let (c0, c1) = capsule_segment(p1, half_height);
            let (d2, _, closest) = dist_point_segment_sq(c0, c1, p0.p);
            let rsum = r0 + r1;
            if d2 > rsum * rsum {
                return None;
            }
            let normal = v3_sub(p0.p, closest);
            let d = d2.sqrt();
            let dir = v3_norm_or(normal, [1.0, 0.0, 0.0]);
            Some((dir, (rsum - d).max(0.0)))
        }
        (AnalyticGeom::Sphere { radius }, AnalyticGeom::Box { half_extents: he }) => {
            let delta = v3_sub(p0.p, p1.p);
            let local = quat_rotate_inv(p1.q, delta);
            let mut clamped = local;
            let mut outside = false;
            for i in 0..3 {
                if clamped[i] < -he[i] {
                    outside = true;
                    clamped[i] = -he[i];
                } else if clamped[i] > he[i] {
                    outside = true;
                    clamped[i] = he[i];
                }
            }
            if outside {
                let pt_rel = quat_rotate(p1.q, clamped);
                let normal = v3_sub(delta, pt_rel);
                let d2 = v3_len_sq(normal);
                if d2 > radius * radius {
                    return None;
                }
                let d = d2.sqrt();
                let dir = v3_norm_or(normal, [1.0, 0.0, 0.0]);
                Some((dir, (radius - d).max(0.0)))
            } else {
                // Sphere center is inside box: push out through nearest box face.
                let mut best_ax = 0usize;
                let mut best_dist = he[0] - local[0].abs();
                for i in 1..3 {
                    let dist = he[i] - local[i].abs();
                    if dist < best_dist {
                        best_dist = dist;
                        best_ax = i;
                    }
                }
                let mut loc_norm = [0.0f32; 3];
                loc_norm[best_ax] = if local[best_ax] >= 0.0 { 1.0 } else { -1.0 };
                let dir = quat_rotate(p1.q, loc_norm);
                Some((dir, (best_dist + radius).max(0.0)))
            }
        }
        (AnalyticGeom::Plane, AnalyticGeom::Plane) => None,
        (
            AnalyticGeom::Plane,
            AnalyticGeom::Capsule {
                radius,
                half_height,
            },
        ) => {
            let pl = WorldPlane::from_pose(p0);
            let (c0, c1) = capsule_segment(p1, half_height);
            let dmin = pl.distance(c0).min(pl.distance(c1)) - radius;
            if dmin > 0.0 {
                return None;
            }
            Some((v3_neg(pl.n), (-dmin).max(0.0)))
        }
        (AnalyticGeom::Plane, AnalyticGeom::Box { half_extents }) => {
            let pl = WorldPlane::from_pose(p0);
            let axes = quat_basis(p1.q);
            let dmin = pl.distance(p1.p) - obb_projected_radius(&axes, half_extents, pl.n);
            if dmin > 0.0 {
                return None;
            }
            Some((v3_neg(pl.n), (-dmin).max(0.0)))
        }
        (
            AnalyticGeom::Capsule {
                radius: r0,
                half_height: h0,
            },
            AnalyticGeom::Capsule {
                radius: r1,
                half_height: h1,
            },
        ) => {
            let (a0, a1) = capsule_segment(p0, h0);
            let (b0, b1) = capsule_segment(p1, h1);
            let (d2, ca, cb) = dist_segment_segment_sq(a0, a1, b0, b1);
            let rsum = r0 + r1;
            if d2 > rsum * rsum {
                return None;
            }
            let d = d2.sqrt();
            let dir = v3_norm_or(v3_sub(ca, cb), [1.0, 0.0, 0.0]);
            Some((dir, (rsum - d).max(0.0)))
        }
        (
            AnalyticGeom::Capsule {
                radius,
                half_height,
            },
            AnalyticGeom::Box { half_extents: he },
        ) => {
            let (c0, c1) = capsule_segment(p0, half_height);
            let (d2, on_seg, on_box) = dist_segment_obb_sq(c0, c1, p1, he);
            if d2 > radius * radius {
                return None;
            }
            if d2 > 1e-12 {
                let d = d2.sqrt();
                let dir = v3_norm_or(v3_sub(on_seg, on_box), [1.0, 0.0, 0.0]);
                return Some((dir, (radius - d).max(0.0)));
            }
            // Segment intersects the OBB interior: SAT over box normals and capsule-axis cross products.
            let axes = quat_basis(p1.q);
            let cap_axis = v3_norm_or(v3_sub(c1, c0), axes[0]);
            let mut best_depth = f32::MAX;
            let mut best_axis = axes[0];

            let mut test_axis = |axis: [f32; 3]| -> bool {
                let mut min0 = v3_dot(c0, axis);
                let mut max0 = v3_dot(c1, axis);
                if min0 > max0 {
                    std::mem::swap(&mut min0, &mut max0);
                }
                min0 -= radius;
                max0 += radius;
                let (min1, max1) = project_obb(&axes, p1.p, he, axis);
                if max0 < min1 || max1 < min0 {
                    return false;
                }
                let depth = (max0 - min1).min(max1 - min0);
                if depth < best_depth {
                    best_depth = depth;
                    best_axis = axis;
                }
                true
            };

            for ax in axes {
                if !test_axis(ax) {
                    return None;
                }
            }
            for ax in axes {
                let cross = v3_cross(cap_axis, ax);
                let cl2 = v3_len_sq(cross);
                if cl2 > 1e-10 {
                    if !test_axis(v3_scale(cross, 1.0 / cl2.sqrt())) {
                        return None;
                    }
                }
            }
            if v3_dot(best_axis, v3_sub(p0.p, p1.p)) < 0.0 {
                best_axis = v3_neg(best_axis);
            }
            Some((best_axis, best_depth.max(0.0)))
        }
        (
            AnalyticGeom::Box { half_extents: e0 },
            AnalyticGeom::Box { half_extents: e1 },
        ) => {
            let axes0 = quat_basis(p0.q);
            let axes1 = quat_basis(p1.q);
            let mut best_depth = f32::MAX;
            let mut best_axis = axes0[0];

            let mut test_axis = |axis: [f32; 3]| -> bool {
                let (min0, max0) = project_obb(&axes0, p0.p, e0, axis);
                let (min1, max1) = project_obb(&axes1, p1.p, e1, axis);
                if max0 < min1 || max1 < min0 {
                    return false;
                }
                let depth = (max0 - min1).min(max1 - min0);
                if depth < best_depth {
                    best_depth = depth;
                    best_axis = axis;
                }
                true
            };

            for ax in axes0 {
                if !test_axis(ax) {
                    return None;
                }
            }
            for ax in axes1 {
                if !test_axis(ax) {
                    return None;
                }
            }
            for a in axes0 {
                for b in axes1 {
                    let cross = v3_cross(a, b);
                    let cl2 = v3_len_sq(cross);
                    if cl2 > 1e-10 {
                        if !test_axis(v3_scale(cross, 1.0 / cl2.sqrt())) {
                            return None;
                        }
                    }
                }
            }
            // Orient MTD so it pushes box0 out of box1.
            if v3_dot(best_axis, v3_sub(p0.p, p1.p)) < 0.0 {
                best_axis = v3_neg(best_axis);
            }
            Some((best_axis, best_depth.max(0.0)))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Unified Convex Support, GJK, EPA, Triangle Math & Sweep Helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum SupportGeom {
    Sphere {
        radius: f32,
    },
    Capsule {
        radius: f32,
        half_height: f32,
    },
    Box {
        half_extents: [f32; 3],
    },
    ConvexMesh {
        view: ConvexMeshView,
        scale: PxMeshScale,
    },
    Triangle {
        verts: [[f32; 3]; 3],
    },
}

#[derive(Clone, Copy)]
struct SupportShape {
    geom: SupportGeom,
    pose: PxTransform,
    inflation: f32,
}

impl SupportShape {
    fn from_analytic(g: AnalyticGeom, pose: PxTransform, inflation: f32) -> Option<Self> {
        let geom = match g {
            AnalyticGeom::Sphere { radius } => SupportGeom::Sphere { radius },
            AnalyticGeom::Capsule {
                radius,
                half_height,
            } => SupportGeom::Capsule {
                radius,
                half_height,
            },
            AnalyticGeom::Box { half_extents } => SupportGeom::Box { half_extents },
            AnalyticGeom::Plane => return None,
        };
        Some(Self {
            geom,
            pose,
            inflation,
        })
    }

    fn from_convex(g: ConvexGeom, pose: PxTransform, inflation: f32) -> Self {
        let geom = match g {
            ConvexGeom::Sphere { radius } => SupportGeom::Sphere { radius },
            ConvexGeom::Capsule {
                radius,
                half_height,
            } => SupportGeom::Capsule {
                radius,
                half_height,
            },
            ConvexGeom::Box { half_extents } => SupportGeom::Box { half_extents },
            ConvexGeom::ConvexMesh { view, scale } => SupportGeom::ConvexMesh { view, scale },
        };
        Self {
            geom,
            pose,
            inflation,
        }
    }

    fn from_triangle(verts: [[f32; 3]; 3]) -> Self {
        Self {
            geom: SupportGeom::Triangle { verts },
            pose: PxTransform {
                q: [0.0, 0.0, 0.0, 1.0],
                p: [0.0, 0.0, 0.0],
            },
            inflation: 0.0,
        }
    }

    unsafe fn center(&self) -> [f32; 3] {
        match self.geom {
            SupportGeom::Sphere { .. } | SupportGeom::Capsule { .. } | SupportGeom::Box { .. } => {
                self.pose.p
            }
            SupportGeom::ConvexMesh { view, scale } => view.world_center(scale, self.pose),
            SupportGeom::Triangle { verts } => [
                (verts[0][0] + verts[1][0] + verts[2][0]) / 3.0,
                (verts[0][1] + verts[1][1] + verts[2][1]) / 3.0,
                (verts[0][2] + verts[1][2] + verts[2][2]) / 3.0,
            ],
        }
    }

    unsafe fn support(&self, dir: [f32; 3]) -> [f32; 3] {
        let udir = v3_norm_or(dir, [1.0, 0.0, 0.0]);
        match self.geom {
            SupportGeom::Sphere { radius } => {
                v3_add(self.pose.p, v3_scale(udir, radius + self.inflation))
            }
            SupportGeom::Capsule {
                radius,
                half_height,
            } => {
                let (p0, p1) = capsule_segment(self.pose, half_height);
                let end = if v3_dot(p0, dir) >= v3_dot(p1, dir) {
                    p0
                } else {
                    p1
                };
                v3_add(end, v3_scale(udir, radius + self.inflation))
            }
            SupportGeom::Box { half_extents: he } => {
                let axes = quat_basis(self.pose.q);
                let sx = if v3_dot(axes[0], dir) >= 0.0 {
                    he[0]
                } else {
                    -he[0]
                };
                let sy = if v3_dot(axes[1], dir) >= 0.0 {
                    he[1]
                } else {
                    -he[1]
                };
                let sz = if v3_dot(axes[2], dir) >= 0.0 {
                    he[2]
                } else {
                    -he[2]
                };
                let corner = v3_add(
                    self.pose.p,
                    v3_add(
                        v3_add(v3_scale(axes[0], sx), v3_scale(axes[1], sy)),
                        v3_scale(axes[2], sz),
                    ),
                );
                if self.inflation > 0.0 {
                    v3_add(corner, v3_scale(udir, self.inflation))
                } else {
                    corner
                }
            }
            SupportGeom::ConvexMesh { view, scale } => {
                let v = view.support(scale, self.pose, dir);
                if self.inflation > 0.0 {
                    v3_add(v, v3_scale(udir, self.inflation))
                } else {
                    v
                }
            }
            SupportGeom::Triangle { verts } => {
                let d0 = v3_dot(verts[0], dir);
                let d1 = v3_dot(verts[1], dir);
                let d2 = v3_dot(verts[2], dir);
                let v = if d0 >= d1 && d0 >= d2 {
                    verts[0]
                } else if d1 >= d2 {
                    verts[1]
                } else {
                    verts[2]
                };
                if self.inflation > 0.0 {
                    v3_add(v, v3_scale(udir, self.inflation))
                } else {
                    v
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct SimplexVert {
    c: [f32; 3], // b - a
    b: [f32; 3], // support on static target geom1
}

/// Closest point on triangle `(a, b, c)` to point `p` with barycentric weights.
fn closest_point_on_triangle(
    a: [f32; 3],
    b: [f32; 3],
    c: [f32; 3],
    p: [f32; 3],
) -> ([f32; 3], [f32; 3]) {
    let ab = v3_sub(b, a);
    let ac = v3_sub(c, a);
    let ap = v3_sub(p, a);
    let d1 = v3_dot(ab, ap);
    let d2 = v3_dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, [1.0, 0.0, 0.0]);
    }
    let bp = v3_sub(p, b);
    let d3 = v3_dot(ab, bp);
    let d4 = v3_dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return (b, [0.0, 1.0, 0.0]);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return (v3_add(a, v3_scale(ab, v)), [1.0 - v, v, 0.0]);
    }
    let cp = v3_sub(p, c);
    let d5 = v3_dot(ab, cp);
    let d6 = v3_dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return (c, [0.0, 0.0, 1.0]);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return (v3_add(a, v3_scale(ac, w)), [1.0 - w, 0.0, w]);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (
            v3_add(b, v3_scale(v3_sub(c, b), w)),
            [0.0, 1.0 - w, w],
        );
    }
    let sum = va + vb + vc;
    if sum <= 1e-20 {
        return (a, [1.0, 0.0, 0.0]);
    }
    let denom = 1.0 / sum;
    let v = vb * denom;
    let w = vc * denom;
    let u = 1.0 - v - w;
    (
        v3_add(a, v3_add(v3_scale(ab, v), v3_scale(ac, w))),
        [u, v, w],
    )
}

/// Reduce simplex `verts[..*len]` to minimal sub-simplex closest to `x`, returning `(closest_c, closest_b)`.
fn reduce_simplex(verts: &mut [SimplexVert; 4], len: &mut usize, x: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    match *len {
        1 => (verts[0].c, verts[0].b),
        2 => {
            let (_, t, closest) = dist_point_segment_sq(verts[0].c, verts[1].c, x);
            let b = v3_add(v3_scale(verts[0].b, 1.0 - t), v3_scale(verts[1].b, t));
            if t <= 0.0 {
                *len = 1;
            } else if t >= 1.0 {
                verts[0] = verts[1];
                *len = 1;
            }
            (closest, b)
        }
        3 => {
            let (closest, w) = closest_point_on_triangle(verts[0].c, verts[1].c, verts[2].c, x);
            let b = v3_add(
                v3_add(v3_scale(verts[0].b, w[0]), v3_scale(verts[1].b, w[1])),
                v3_scale(verts[2].b, w[2]),
            );
            let mut out = [verts[0]; 4];
            let mut n = 0usize;
            for i in 0..3 {
                if w[i] > 0.0 {
                    out[n] = verts[i];
                    n += 1;
                }
            }
            if n > 0 {
                verts[..n].copy_from_slice(&out[..n]);
                *len = n;
            }
            (closest, b)
        }
        4 => {
            // Check if x is inside tetrahedron; otherwise pick closest of the 4 triangular faces.
            let faces = [[0, 1, 2], [0, 3, 1], [0, 2, 3], [1, 3, 2]];
            let mut inside = true;
            let mut best_d2 = f32::MAX;
            let mut best_c = verts[0].c;
            let mut best_b = verts[0].b;
            let mut best_face = [0usize; 3];
            let mut best_w = [1.0f32, 0.0, 0.0];

            for f in faces {
                let opp = 6 - f[0] - f[1] - f[2];
                let a = verts[f[0]].c;
                let b = verts[f[1]].c;
                let c = verts[f[2]].c;
                let d = verts[opp].c;
                let n = v3_cross(v3_sub(b, a), v3_sub(c, a));
                let sign_d = v3_dot(v3_sub(d, a), n);
                let sign_x = v3_dot(v3_sub(x, a), n);
                if sign_d.abs() <= 1e-10 || sign_d * sign_x < 0.0 {
                    inside = false;
                }
                let (cp, w) = closest_point_on_triangle(a, b, c, x);
                let d2 = v3_len_sq(v3_sub(x, cp));
                if d2 < best_d2 {
                    best_d2 = d2;
                    best_c = cp;
                    best_b = v3_add(
                        v3_add(
                            v3_scale(verts[f[0]].b, w[0]),
                            v3_scale(verts[f[1]].b, w[1]),
                        ),
                        v3_scale(verts[f[2]].b, w[2]),
                    );
                    best_face = f;
                    best_w = w;
                }
            }
            if inside {
                return (x, best_b);
            }
            let mut out = [verts[0]; 4];
            let mut n = 0usize;
            for i in 0..3 {
                if best_w[i] > 0.0 {
                    out[n] = verts[best_face[i]];
                    n += 1;
                }
            }
            if n > 0 {
                verts[..n].copy_from_slice(&out[..n]);
                *len = n;
            }
            (best_c, best_b)
        }
        _ => ([0.0; 3], [0.0; 3]),
    }
}

/// Gino van den Bergen GJK Raycast (sweeps convex `shape_a` along `unit_dir` up to `max_dist` against `shape_b`).
///
/// Parameterized directly by distance `t in [0, max_dist]` so large `max_dist` values never lose precision
/// or overflow `f32`. Returns `Some((distance, normal_out_of_b, point_on_b))` on hit.
unsafe fn gjk_raycast_convex(
    shape_a: SupportShape,
    shape_b: SupportShape,
    unit_dir: [f32; 3],
    max_dist: f32,
) -> Option<(f32, [f32; 3], [f32; 3])> {
    let mut t = 0.0f32;
    let mut x = [0.0f32; 3];
    let mut normal = v3_neg(unit_dir);

    let center_a = shape_a.center();
    let center_b = shape_b.center();
    let mut v = v3_sub(center_a, center_b);
    if v3_len_sq(v) < 1e-12 {
        v = v3_neg(unit_dir);
    }

    let mut verts = [SimplexVert {
        c: [0.0; 3],
        b: center_b,
    }; 4];
    let mut len = 0usize;
    let mut last_b = center_b;

    const MAX_ITERS: usize = 96;
    const EPS_SQ: f32 = 1e-8;

    for _ in 0..MAX_ITERS {
        let v_len2 = v3_len_sq(v);
        if v_len2 <= EPS_SQ {
            break;
        }
        let b_sup = shape_b.support(v);
        let a_sup = shape_a.support(v3_neg(v));
        let p = v3_sub(b_sup, a_sup);
        let w = v3_sub(x, p);
        let v_dot_w = v3_dot(v, w);

        if v_dot_w > 1e-7 {
            let v_dot_d = v3_dot(v, unit_dir);
            if v_dot_d >= 0.0 {
                return None;
            }
            let delta_t = -v_dot_w / v_dot_d;
            t += delta_t;
            if t > max_dist {
                return None;
            }
            x = v3_scale(unit_dir, t);
            normal = v;
            verts[0] = SimplexVert { c: p, b: b_sup };
            len = 1;
            last_b = b_sup;
            v = v3_sub(x, p);
            continue;
        }

        // Check for convergence (no closer support point exists along v).
        if v_len2 - v_dot_w <= 1e-6 * v_len2.max(1.0) {
            if v_len2 > 1e-5 {
                return None;
            }
            break;
        }

        if len < 4 {
            verts[len] = SimplexVert { c: p, b: b_sup };
            len += 1;
        }
        let (closest_c, closest_b) = reduce_simplex(&mut verts, &mut len, x);
        last_b = closest_b;
        v = v3_sub(x, closest_c);
    }

    if v3_len_sq(v) > 1e-4 {
        return None;
    }

    let dist = t.clamp(0.0, max_dist);
    let n = v3_norm_or(normal, v3_neg(unit_dir));
    Some((dist, n, last_b))
}

/// Slab-clipped ray interval `[t_enter, t_exit]` against AABB `[min_b, max_b]` within `[0, max_dist]`.
fn ray_aabb_slab(
    min_b: [f32; 3],
    max_b: [f32; 3],
    origin: [f32; 3],
    dir: [f32; 3],
    max_dist: f32,
) -> Option<(f32, f32)> {
    let mut tmin = 0.0f32;
    let mut tmax = max_dist;
    for i in 0..3 {
        if dir[i].abs() < 1e-12 {
            if origin[i] < min_b[i] - 1e-5 || origin[i] > max_b[i] + 1e-5 {
                return None;
            }
        } else {
            let inv = 1.0 / dir[i];
            let mut t0 = (min_b[i] - origin[i]) * inv;
            let mut t1 = (max_b[i] - origin[i]) * inv;
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
            }
            tmin = tmin.max(t0);
            tmax = tmax.min(t1);
            if tmin > tmax + 1e-5 {
                return None;
            }
        }
    }
    Some((tmin.max(0.0), tmax.min(max_dist)))
}

/// Exact Möller–Trumbore ray-triangle intersection.
/// Returns `Some((t, u, v, normal))` with `t in [0, max_dist]` and `normal` opposing `dir`.
fn ray_triangle(
    origin: [f32; 3],
    dir: [f32; 3],
    max_dist: f32,
    v0: [f32; 3],
    v1: [f32; 3],
    v2: [f32; 3],
    double_sided: bool,
) -> Option<(f32, f32, f32, [f32; 3])> {
    let e1 = v3_sub(v1, v0);
    let e2 = v3_sub(v2, v0);
    let pvec = v3_cross(dir, e2);
    let det = v3_dot(e1, pvec);
    if double_sided {
        if det.abs() <= 1e-9 {
            return None;
        }
    } else if det <= 1e-9 {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = v3_sub(origin, v0);
    let u = v3_dot(tvec, pvec) * inv_det;
    if !(-1e-6..=1.0 + 1e-6).contains(&u) {
        return None;
    }
    let qvec = v3_cross(tvec, e1);
    let v = v3_dot(dir, qvec) * inv_det;
    if v < -1e-6 || u + v > 1.0 + 1e-6 {
        return None;
    }
    let t = v3_dot(e2, qvec) * inv_det;
    if t < 0.0 || t > max_dist {
        return None;
    }
    let uc = u.clamp(0.0, 1.0);
    let vc = v.clamp(0.0, 1.0 - uc);
    let mut n = v3_norm_or(v3_cross(e1, e2), v3_neg(dir));
    if det < 0.0 {
        n = v3_neg(n);
    }
    Some((t, uc, vc, n))
}

/// Exact analytical squared distance + closest points between segment `[p0, p1]` and triangle `[v0, v1, v2]`.
fn dist_segment_triangle_sq(
    p0: [f32; 3],
    p1: [f32; 3],
    tri: [[f32; 3]; 3],
) -> (f32, [f32; 3], [f32; 3]) {
    let seg_dir = v3_sub(p1, p0);
    let seg_len = v3_len(seg_dir);
    if seg_len > 1e-8 {
        let udir = v3_scale(seg_dir, 1.0 / seg_len);
        if let Some((t, _, _, _)) = ray_triangle(p0, udir, seg_len, tri[0], tri[1], tri[2], true) {
            let hit = v3_add(p0, v3_scale(udir, t));
            return (0.0, hit, hit);
        }
    }

    let (cp0, _) = closest_point_on_triangle(tri[0], tri[1], tri[2], p0);
    let mut best_sq = v3_len_sq(v3_sub(p0, cp0));
    let mut best_seg = p0;
    let mut best_tri = cp0;

    let (cp1, _) = closest_point_on_triangle(tri[0], tri[1], tri[2], p1);
    let d1 = v3_len_sq(v3_sub(p1, cp1));
    if d1 < best_sq {
        best_sq = d1;
        best_seg = p1;
        best_tri = cp1;
    }

    for (ea, eb) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
        let (d2, cs, ct) = dist_segment_segment_sq(p0, p1, ea, eb);
        if d2 < best_sq {
            best_sq = d2;
            best_seg = cs;
            best_tri = ct;
        }
    }
    (best_sq, best_seg, best_tri)
}

/// Exact 13-axis SAT penetration pushing OBB `(pose, he)` out of world triangle `tri`.
/// Returns `Some((world_dir, depth))` if overlapping, `None` if separated.
fn penetration_obb_triangle(
    pose: PxTransform,
    he: [f32; 3],
    tri: [[f32; 3]; 3],
) -> Option<([f32; 3], f32)> {
    let v0 = pose_transform_inv(pose, tri[0]);
    let v1 = pose_transform_inv(pose, tri[1]);
    let v2 = pose_transform_inv(pose, tri[2]);

    let mut best_depth = f32::MAX;
    let mut best_local_dir = [0.0f32, 1.0, 0.0];

    let mut test_axis = |axis: [f32; 3]| -> bool {
        let p0 = v3_dot(v0, axis);
        let p1 = v3_dot(v1, axis);
        let p2 = v3_dot(v2, axis);
        let t_min = p0.min(p1).min(p2);
        let t_max = p0.max(p1).max(p2);
        let r = he[0] * axis[0].abs() + he[1] * axis[1].abs() + he[2] * axis[2].abs();
        let b_min = -r;
        let b_max = r;
        let push_pos = t_max - b_min; // move box along +axis so b_min' >= t_max
        let push_neg = b_max - t_min; // move box along -axis so b_max' <= t_min
        if push_pos < 0.0 || push_neg < 0.0 {
            return false;
        }
        let (depth, dir) = if push_pos <= push_neg {
            (push_pos, axis)
        } else {
            (push_neg, v3_neg(axis))
        };
        if depth < best_depth {
            best_depth = depth;
            best_local_dir = dir;
        }
        true
    };

    // 3 OBB face axes.
    for ax in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
        if !test_axis(ax) {
            return None;
        }
    }

    // Triangle face normal.
    let edges = [v3_sub(v1, v0), v3_sub(v2, v1), v3_sub(v0, v2)];
    let tn = v3_cross(edges[0], v3_sub(v2, v0));
    let tn_l2 = v3_len_sq(tn);
    if tn_l2 > 1e-12 {
        if !test_axis(v3_scale(tn, 1.0 / tn_l2.sqrt())) {
            return None;
        }
    }

    // 9 edge cross-product axes (box_axis x tri_edge).
    for ax in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
        for e in edges {
            let c = v3_cross(ax, e);
            let cl2 = v3_len_sq(c);
            if cl2 > 1e-10 {
                if !test_axis(v3_scale(c, 1.0 / cl2.sqrt())) {
                    return None;
                }
            }
        }
    }

    Some((quat_rotate(pose.q, best_local_dir), best_depth.max(0.0)))
}

#[inline]
fn overlap_obb_triangle(pose: PxTransform, he: [f32; 3], tri: [[f32; 3]; 3]) -> bool {
    penetration_obb_triangle(pose, he, tri).is_some()
}

/// GJK intersection test on Minkowski difference `C = shape_b - shape_a`.
/// Returns `Some((simplex, len))` when `0 in C`, or `None` if strictly separated.
unsafe fn gjk_intersect(
    shape_a: SupportShape,
    shape_b: SupportShape,
) -> Option<([SimplexVert; 4], usize)> {
    let center_a = shape_a.center();
    let center_b = shape_b.center();
    let mut dir = v3_sub(center_b, center_a);
    if v3_len_sq(dir) < 1e-12 {
        dir = [1.0, 0.0, 0.0];
    }

    let b0 = shape_b.support(dir);
    let a0 = shape_a.support(v3_neg(dir));
    let p0 = v3_sub(b0, a0);
    if v3_len_sq(p0) <= 1e-10 {
        return Some(([SimplexVert { c: p0, b: b0 }; 4], 1));
    }

    let mut verts = [SimplexVert { c: p0, b: b0 }; 4];
    let mut len = 1usize;
    let mut v = p0; // closest point on simplex to origin (we search along -v)

    for _ in 0..64 {
        let v_len2 = v3_len_sq(v);
        if v_len2 <= 1e-10 {
            return Some((verts, len));
        }
        let search = v3_neg(v);
        let b_sup = shape_b.support(search);
        let a_sup = shape_a.support(v);
        let p = v3_sub(b_sup, a_sup);

        // If the extreme point along `-v` doesn't reach the origin, `v` separates A and B.
        if v3_dot(p, search) < -1e-6 {
            return None;
        }
        // Check if support made no progress beyond current closest point `v`.
        if v_len2 - v3_dot(v, p) <= 1e-6 * v_len2.max(1.0) {
            return if v_len2 <= 1e-8 {
                Some((verts, len))
            } else {
                None
            };
        }

        if len < 4 {
            verts[len] = SimplexVert { c: p, b: b_sup };
            len += 1;
        }
        let (closest, _) = reduce_simplex(&mut verts, &mut len, [0.0; 3]);
        v = closest;
        if len == 4 && v3_len_sq(v) <= 1e-10 {
            return Some((verts, len));
        }
    }

    if v3_len_sq(v) <= 1e-6 {
        Some((verts, len))
    } else {
        None
    }
}

/// Expanding Polytope Algorithm (EPA) on `C = shape_b - shape_a` given a GJK overlapping simplex.
/// Returns `Some((mtd_dir, depth))` pushing `shape_a` out of `shape_b`.
unsafe fn gjk_epa_penetration(
    shape_a: SupportShape,
    shape_b: SupportShape,
) -> Option<([f32; 3], f32)> {
    let (simplex, s_len) = gjk_intersect(shape_a, shape_b)?;

    let support_c = |dir: [f32; 3]| -> [f32; 3] {
        v3_sub(shape_b.support(dir), shape_a.support(v3_neg(dir)))
    };

    // Deduplicate initial simplex vertices and expand to a non-degenerate tetrahedron containing 0.
    let mut pts: Vec<[f32; 3]> = Vec::with_capacity(64);
    for sv in simplex.iter().take(s_len) {
        if pts.iter().all(|q| v3_len_sq(v3_sub(*q, sv.c)) > 1e-10) {
            pts.push(sv.c);
        }
    }

    let cardinals: [[f32; 3]; 6] = [
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
    ];

    if pts.is_empty() {
        pts.push(support_c([1.0, 0.0, 0.0]));
    }
    if pts.len() == 1 {
        for d in cardinals {
            let p = support_c(d);
            if v3_len_sq(v3_sub(p, pts[0])) > 1e-8 {
                pts.push(p);
                break;
            }
        }
    }
    if pts.len() == 2 {
        let e = v3_sub(pts[1], pts[0]);
        for d in cardinals {
            let perp = v3_cross(e, d);
            if v3_len_sq(perp) <= 1e-10 {
                continue;
            }
            for sign in [1.0f32, -1.0] {
                let p = support_c(v3_scale(perp, sign));
                let area2 = v3_len_sq(v3_cross(e, v3_sub(p, pts[0])));
                if area2 > 1e-8 {
                    pts.push(p);
                    break;
                }
            }
            if pts.len() == 3 {
                break;
            }
        }
    }
    if pts.len() == 3 {
        let n = v3_cross(v3_sub(pts[1], pts[0]), v3_sub(pts[2], pts[0]));
        if v3_len_sq(n) > 1e-12 {
            for sign in [1.0f32, -1.0] {
                let p = support_c(v3_scale(n, sign));
                let vol = v3_dot(v3_sub(p, pts[0]), n).abs();
                if vol > 1e-7 {
                    pts.push(p);
                    break;
                }
            }
        }
    }

    if pts.len() < 4 {
        let fallback = v3_norm_or(v3_sub(shape_a.center(), shape_b.center()), [0.0, 1.0, 0.0]);
        return Some((fallback, 0.0));
    }

    #[derive(Clone, Copy)]
    struct EpaFace {
        idx: [usize; 3],
        normal: [f32; 3],
        dist: f32,
    }

    let make_face = |pts: &[[f32; 3]], a: usize, b: usize, c: usize| -> Option<EpaFace> {
        let raw = v3_cross(v3_sub(pts[b], pts[a]), v3_sub(pts[c], pts[a]));
        let l2 = v3_len_sq(raw);
        if l2 <= 1e-14 {
            return None;
        }
        let n = v3_scale(raw, 1.0 / l2.sqrt());
        let d = v3_dot(n, pts[a]);
        Some(EpaFace {
            idx: [a, b, c],
            normal: n,
            dist: d,
        })
    };

    // Build initial 4 outward-oriented tetrahedron faces.
    let mut faces: Vec<EpaFace> = Vec::with_capacity(64);
    for [a, b, c, opp] in [[0, 1, 2, 3], [0, 3, 1, 2], [0, 2, 3, 1], [1, 3, 2, 0]] {
        let n = v3_cross(v3_sub(pts[b], pts[a]), v3_sub(pts[c], pts[a]));
        let (ib, ic) = if v3_dot(n, v3_sub(pts[opp], pts[a])) > 0.0 {
            (c, b)
        } else {
            (b, c)
        };
        if let Some(f) = make_face(&pts, a, ib, ic) {
            faces.push(f);
        }
    }
    if faces.is_empty() {
        let fallback = v3_norm_or(v3_sub(shape_a.center(), shape_b.center()), [0.0, 1.0, 0.0]);
        return Some((fallback, 0.0));
    }

    for _ in 0..64 {
        let (best_idx, best_face) = faces
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| a.dist.total_cmp(&b.dist))
            .map(|(i, f)| (i, *f))?;
        let _ = best_idx;

        let p = support_c(best_face.normal);
        let d_p = v3_dot(p, best_face.normal);
        if d_p - best_face.dist <= 1e-4 || pts.len() >= 128 {
            return Some((best_face.normal, best_face.dist.max(0.0)));
        }

        // Collect all faces visible from `p` and find their boundary horizon edges.
        let mut visible_edges: Vec<(usize, usize)> = Vec::new();
        let mut keep: Vec<EpaFace> = Vec::with_capacity(faces.len());
        let mut removed_any = false;
        for f in faces {
            if v3_dot(f.normal, v3_sub(p, pts[f.idx[0]])) > 1e-6 {
                removed_any = true;
                visible_edges.push((f.idx[0], f.idx[1]));
                visible_edges.push((f.idx[1], f.idx[2]));
                visible_edges.push((f.idx[2], f.idx[0]));
            } else {
                keep.push(f);
            }
        }
        if !removed_any {
            return Some((best_face.normal, best_face.dist.max(0.0)));
        }

        let p_idx = pts.len();
        pts.push(p);
        let mut added = 0usize;
        for &(u, v) in &visible_edges {
            // An oriented edge `(u, v)` is on the silhouette iff `(v, u)` was not also removed.
            if !visible_edges.contains(&(v, u)) {
                if let Some(nf) = make_face(&pts, u, v, p_idx) {
                    keep.push(nf);
                    added += 1;
                }
            }
        }
        if added == 0 || keep.is_empty() {
            return Some((best_face.normal, best_face.dist.max(0.0)));
        }
        faces = keep;
    }

    faces
        .iter()
        .min_by(|a, b| a.dist.total_cmp(&b.dist))
        .map(|f| (f.normal, f.dist.max(0.0)))
}

/// Exact GJK squared distance and closest point from `pt` to convex hull `(view, scale, pose)`.
unsafe fn gjk_point_convex_sq(
    pt: [f32; 3],
    view: ConvexMeshView,
    scale: PxMeshScale,
    pose: PxTransform,
) -> (f32, [f32; 3]) {
    let first = view.world_vertex(0, scale, pose);
    let mut verts = [SimplexVert { c: first, b: first }; 4];
    let mut len = 1usize;
    let mut closest = first;
    let mut v = v3_sub(closest, pt);

    for _ in 0..64 {
        let v_len2 = v3_len_sq(v);
        if v_len2 <= 1e-12 {
            return (0.0, pt);
        }
        let s = view.support(scale, pose, v3_neg(v));
        let w = v3_sub(s, pt);
        if v_len2 - v3_dot(v, w) <= 1e-6 * v_len2.max(1.0) {
            return (v_len2, closest);
        }
        if len < 4 {
            verts[len] = SimplexVert { c: s, b: s };
            len += 1;
        }
        let (new_c, _) = reduce_simplex(&mut verts, &mut len, pt);
        closest = new_c;
        v = v3_sub(closest, pt);
        if len == 4 && v3_len_sq(v) <= 1e-12 {
            return (0.0, pt);
        }
    }
    (v3_len_sq(v), closest)
}

/// Exact squared distance and closest point from `pt` to a cooked `ConvexMesh`.
/// Returns `Some((0.0, pt))` if inside, `Some((sq_dist, closest))` if outside, `None` if empty.
unsafe fn point_distance_convex_mesh(
    pt: [f32; 3],
    view: ConvexMeshView,
    scale: PxMeshScale,
    pose: PxTransform,
) -> Option<(f32, [f32; 3])> {
    if !view.has_hull() {
        return None;
    }
    if view.nb_polys > 0 && !view.polygons.is_null() {
        let mut all_inside = true;
        let mut any_plane = false;
        for i in 0..view.nb_polys {
            let (plane, _, _) = view.polygon(i);
            if let Some(pl) = scale.transform_plane_to_world(pose, plane) {
                any_plane = true;
                if pl.distance(pt) > 1e-6 {
                    all_inside = false;
                    break;
                }
            }
        }
        if any_plane && all_inside {
            return Some((0.0, pt));
        }

        // Outside: compute exact minimum distance across all fan-triangulated polygon faces.
        if !view.index_buf.is_null() {
            let mut best_sq = f32::MAX;
            let mut best_cp = pt;
            let mut tested_any = false;
            for i in 0..view.nb_polys {
                let (_, index_base, nb_v) = view.polygon(i);
                let count = nb_v as usize;
                if count < 3 {
                    continue;
                }
                let Some(i0) = view.poly_vert_index(index_base, 0) else {
                    continue;
                };
                let v0 = view.world_vertex(i0, scale, pose);
                for k in 1..(count - 1) {
                    let (Some(ik), Some(ik1)) = (
                        view.poly_vert_index(index_base, k),
                        view.poly_vert_index(index_base, k + 1),
                    ) else {
                        continue;
                    };
                    let vk = view.world_vertex(ik, scale, pose);
                    let vk1 = view.world_vertex(ik1, scale, pose);
                    let (cp, _) = closest_point_on_triangle(v0, vk, vk1, pt);
                    let d2 = v3_len_sq(v3_sub(pt, cp));
                    tested_any = true;
                    if d2 < best_sq {
                        best_sq = d2;
                        best_cp = cp;
                    }
                }
            }
            if tested_any {
                return Some((best_sq, best_cp));
            }
        }
    }

    Some(gjk_point_convex_sq(pt, view, scale, pose))
}

/// World-space AABB for any bounded convex query primitive (with optional additive `margin`).
unsafe fn convex_world_bounds(g: ConvexGeom, pose: PxTransform, margin: f32) -> Option<PxBounds3> {
    let m = margin.max(0.0);
    let b = match g {
        ConvexGeom::Sphere { radius } => {
            let e = radius + m;
            PxBounds3 {
                minimum: [pose.p[0] - e, pose.p[1] - e, pose.p[2] - e],
                maximum: [pose.p[0] + e, pose.p[1] + e, pose.p[2] + e],
            }
        }
        ConvexGeom::Capsule {
            radius,
            half_height,
        } => {
            let d = quat_basis(pose.q)[0];
            let mut ext = [0.0f32; 3];
            for i in 0..3 {
                ext[i] = d[i].abs() * half_height + radius + m;
            }
            PxBounds3 {
                minimum: v3_sub(pose.p, ext),
                maximum: v3_add(pose.p, ext),
            }
        }
        ConvexGeom::Box { half_extents: he } => {
            let axes = quat_basis(pose.q);
            let mut ext = [0.0f32; 3];
            for i in 0..3 {
                ext[i] = (axes[0][i] * he[0]).abs()
                    + (axes[1][i] * he[1]).abs()
                    + (axes[2][i] * he[2]).abs()
                    + m;
            }
            PxBounds3 {
                minimum: v3_sub(pose.p, ext),
                maximum: v3_add(pose.p, ext),
            }
        }
        ConvexGeom::ConvexMesh { view, scale } => view.world_bounds(scale, pose)?.expand(m),
    };
    Some(b)
}

/// Exact overlap test between a bounded convex primitive and a world-space triangle.
unsafe fn overlap_convex_vs_triangle(
    g0: ConvexGeom,
    p0: PxTransform,
    tri: [[f32; 3]; 3],
) -> bool {
    match g0 {
        ConvexGeom::Sphere { radius } => {
            let (cp, _) = closest_point_on_triangle(tri[0], tri[1], tri[2], p0.p);
            v3_len_sq(v3_sub(p0.p, cp)) <= radius * radius
        }
        ConvexGeom::Capsule {
            radius,
            half_height,
        } => {
            let (c0, c1) = capsule_segment(p0, half_height);
            let (d2, _, _) = dist_segment_triangle_sq(c0, c1, tri);
            d2 <= radius * radius
        }
        ConvexGeom::Box { half_extents } => overlap_obb_triangle(p0, half_extents, tri),
        ConvexGeom::ConvexMesh { .. } => {
            let sa = SupportShape::from_convex(g0, p0, 0.0);
            let sb = SupportShape::from_triangle(tri);
            gjk_intersect(sa, sb).is_some()
        }
    }
}

/// Exact MTD `(dir, depth)` pushing bounded convex primitive `g0` at `p0` out of world triangle `tri`.
unsafe fn penetration_convex_vs_triangle(
    g0: ConvexGeom,
    p0: PxTransform,
    tri: [[f32; 3]; 3],
) -> Option<([f32; 3], f32)> {
    match g0 {
        ConvexGeom::Sphere { radius } => {
            let (cp, _) = closest_point_on_triangle(tri[0], tri[1], tri[2], p0.p);
            let delta = v3_sub(p0.p, cp);
            let d2 = v3_len_sq(delta);
            if d2 > radius * radius {
                return None;
            }
            if d2 > 1e-12 {
                let d = d2.sqrt();
                Some((v3_scale(delta, 1.0 / d), (radius - d).max(0.0)))
            } else {
                let tn = v3_norm_or(
                    v3_cross(v3_sub(tri[1], tri[0]), v3_sub(tri[2], tri[0])),
                    [0.0, 1.0, 0.0],
                );
                Some((tn, radius.max(0.0)))
            }
        }
        ConvexGeom::Capsule {
            radius,
            half_height,
        } => {
            let (c0, c1) = capsule_segment(p0, half_height);
            let (d2, seg_pt, tri_pt) = dist_segment_triangle_sq(c0, c1, tri);
            if d2 > radius * radius {
                return None;
            }
            if d2 > 1e-12 {
                let d = d2.sqrt();
                let dir = v3_norm_or(v3_sub(seg_pt, tri_pt), [0.0, 1.0, 0.0]);
                Some((dir, (radius - d).max(0.0)))
            } else {
                let sa = SupportShape::from_convex(g0, p0, 0.0);
                let sb = SupportShape::from_triangle(tri);
                gjk_epa_penetration(sa, sb)
            }
        }
        ConvexGeom::Box { half_extents } => penetration_obb_triangle(p0, half_extents, tri),
        ConvexGeom::ConvexMesh { .. } => {
            let sa = SupportShape::from_convex(g0, p0, 0.0);
            let sb = SupportShape::from_triangle(tri);
            gjk_epa_penetration(sa, sb)
        }
    }
}

/// Iterative greedy max-depth Gauss-Seidel MTD over a set of candidate triangles (matches `GuMTD.cpp`).
unsafe fn compute_penetration_vs_triangles(
    g0: ConvexGeom,
    p0: PxTransform,
    tris: &[[[f32; 3]; 3]],
) -> Option<([f32; 3], f32)> {
    if tris.is_empty() {
        return None;
    }
    let mut cur_p0 = p0;
    let mut accum = [0.0f32; 3];
    let mut any_overlap = false;
    let mut last_dir = [0.0f32, 1.0, 0.0];

    for _ in 0..8 {
        let mut deepest_depth = -1.0f32;
        let mut deepest_dir = [0.0f32, 1.0, 0.0];
        for &tri in tris {
            if let Some((dir, depth)) = penetration_convex_vs_triangle(g0, cur_p0, tri) {
                any_overlap = true;
                if depth > deepest_depth {
                    deepest_depth = depth;
                    deepest_dir = dir;
                }
            }
        }
        if deepest_depth < 0.0 {
            break;
        }
        last_dir = deepest_dir;
        if deepest_depth <= 1e-6 {
            break;
        }
        let step = v3_scale(deepest_dir, deepest_depth);
        cur_p0.p = v3_add(cur_p0.p, step);
        accum = v3_add(accum, step);
    }

    if !any_overlap {
        return None;
    }
    let total_depth = v3_len(accum);
    if total_depth > 1e-6 {
        Some((v3_scale(accum, 1.0 / total_depth), total_depth))
    } else {
        Some((v3_norm_or(last_dir, [0.0, 1.0, 0.0]), 0.0))
    }
}

/// Sphere vs ConvexMesh penetration (exact polygon-plane interior + face/GJK exterior).
unsafe fn penetration_sphere_vs_convex(
    radius: f32,
    sphere_pose: PxTransform,
    view: ConvexMeshView,
    scale: PxMeshScale,
    convex_pose: PxTransform,
) -> Option<([f32; 3], f32)> {
    if !view.has_hull() {
        return None;
    }
    if view.nb_polys > 0 && !view.polygons.is_null() {
        let mut max_d = -f32::MAX;
        let mut best_n = [0.0f32, 1.0, 0.0];
        let mut any_plane = false;
        for i in 0..view.nb_polys {
            let (plane, _, _) = view.polygon(i);
            if let Some(pl) = scale.transform_plane_to_world(convex_pose, plane) {
                any_plane = true;
                let d = pl.distance(sphere_pose.p);
                if d > max_d {
                    max_d = d;
                    best_n = pl.n;
                }
            }
        }
        if any_plane && max_d <= 0.0 {
            return Some((best_n, (radius - max_d).max(0.0)));
        }
        let (d2, cp) = point_distance_convex_mesh(sphere_pose.p, view, scale, convex_pose)?;
        if d2 > radius * radius {
            return None;
        }
        let d = d2.sqrt();
        let dir = v3_norm_or(v3_sub(sphere_pose.p, cp), best_n);
        return Some((dir, (radius - d).max(0.0)));
    }
    let sa = SupportShape::from_convex(ConvexGeom::Sphere { radius }, sphere_pose, 0.0);
    let sb = SupportShape::from_convex(ConvexGeom::ConvexMesh { view, scale }, convex_pose, 0.0);
    gjk_epa_penetration(sa, sb)
}

/// Complete overlap test across all 7 PhysX 3.4 geometry types.
unsafe fn overlap_geom(g0: Geom, p0: PxTransform, g1: Geom, p1: PxTransform) -> bool {
    if let (Some(a0), Some(a1)) = (g0.as_analytic(), g1.as_analytic()) {
        return overlap_analytic(a0, p0, a1, p1);
    }
    if g0.type_ord() > g1.type_ord() {
        return overlap_geom(g1, p1, g0, p0);
    }
    match (g0, g1) {
        // Plane vs ConvexMesh
        (Geom::Plane, Geom::ConvexMesh { view, scale }) => {
            if !view.has_hull() {
                return false;
            }
            let pl = WorldPlane::from_pose(p0);
            for i in 0..view.nb_verts {
                if pl.distance(view.world_vertex(i, scale, p1)) <= 0.0 {
                    return true;
                }
            }
            false
        }
        // Sphere vs ConvexMesh
        (Geom::Sphere { radius }, Geom::ConvexMesh { view, scale }) => {
            let Some((d2, _)) = point_distance_convex_mesh(p0.p, view, scale, p1) else {
                return false;
            };
            d2 <= radius * radius
        }
        // Capsule / Box / ConvexMesh vs ConvexMesh
        (g_left, Geom::ConvexMesh { view, scale }) => {
            let Some(c0) = g_left.as_convex() else {
                return false;
            };
            if !view.has_hull() {
                return false;
            }
            if let (Some(b0), Some(b1)) = (
                convex_world_bounds(c0, p0, 0.0),
                view.world_bounds(scale, p1),
            ) {
                if !b0.overlaps(&b1) {
                    return false;
                }
            }
            let sa = SupportShape::from_convex(c0, p0, 0.0);
            let sb = SupportShape::from_convex(ConvexGeom::ConvexMesh { view, scale }, p1, 0.0);
            gjk_intersect(sa, sb).is_some()
        }
        // Any bounded convex primitive vs TriangleMesh
        (g_left, Geom::TriangleMesh { view, scale, .. }) => {
            let Some(c0) = g_left.as_convex() else {
                return false;
            };
            if !view.has_mesh() {
                return false;
            }
            let Some(b0) = convex_world_bounds(c0, p0, 0.0) else {
                return false;
            };
            if let Some(b1) = view.world_bounds(scale, p1, false) {
                if !b0.overlaps(&b1) {
                    return false;
                }
            }
            for tri_idx in 0..view.nb_tris {
                let Some((tri, _)) = view.world_triangle(tri_idx, scale, p1) else {
                    continue;
                };
                if !b0.overlaps(&PxBounds3::from_triangle(tri)) {
                    continue;
                }
                if overlap_convex_vs_triangle(c0, p0, tri) {
                    return true;
                }
            }
            false
        }
        // Any bounded convex primitive vs HeightField
        (
            g_left,
            Geom::HeightField {
                view,
                height_scale,
                row_scale,
                column_scale,
                ..
            },
        ) => {
            let Some(c0) = g_left.as_convex() else {
                return false;
            };
            if !view.has_samples() {
                return false;
            }
            let Some(b0) = convex_world_bounds(c0, p0, 0.0) else {
                return false;
            };
            let Some((r_lo, r_hi, c_lo, c_hi)) =
                view.cell_range_for_world_bounds(b0, row_scale, column_scale, p1)
            else {
                return false;
            };
            for r in r_lo..=r_hi {
                for c in c_lo..=c_hi {
                    let (t0, t1) =
                        view.cell_triangles(r, c, height_scale, row_scale, column_scale, p1);
                    if let Some((_, tri)) = t0 {
                        if b0.overlaps(&PxBounds3::from_triangle(tri))
                            && overlap_convex_vs_triangle(c0, p0, tri)
                        {
                            return true;
                        }
                    }
                    if let Some((_, tri)) = t1 {
                        if b0.overlaps(&PxBounds3::from_triangle(tri))
                            && overlap_convex_vs_triangle(c0, p0, tri)
                        {
                            return true;
                        }
                    }
                }
            }
            false
        }
        // Plane-TriangleMesh, Plane-HeightField, TriangleMesh-TriangleMesh,
        // TriangleMesh-HeightField, HeightField-HeightField cleanly return false per PhysX 3.4 spec.
        _ => false,
    }
}

/// Complete penetration (MTD) test across all 7 PhysX 3.4 geometry types.
/// Returns `Some((dir, depth))` pushing `g0` out of `g1`.
unsafe fn compute_penetration_geom(
    g0: Geom,
    p0: PxTransform,
    g1: Geom,
    p1: PxTransform,
) -> Option<([f32; 3], f32)> {
    if let (Some(a0), Some(a1)) = (g0.as_analytic(), g1.as_analytic()) {
        return compute_penetration_analytic(a0, p0, a1, p1);
    }
    if g0.type_ord() > g1.type_ord() {
        let (dir, depth) = compute_penetration_geom(g1, p1, g0, p0)?;
        return Some((v3_neg(dir), depth));
    }
    match (g0, g1) {
        // Plane vs ConvexMesh
        (Geom::Plane, Geom::ConvexMesh { view, scale }) => {
            if !view.has_hull() {
                return None;
            }
            let pl = WorldPlane::from_pose(p0);
            let mut min_d = f32::MAX;
            for i in 0..view.nb_verts {
                let d = pl.distance(view.world_vertex(i, scale, p1));
                if d < min_d {
                    min_d = d;
                }
            }
            if min_d > 0.0 {
                return None;
            }
            Some((v3_neg(pl.n), (-min_d).max(0.0)))
        }
        // Sphere vs ConvexMesh
        (Geom::Sphere { radius }, Geom::ConvexMesh { view, scale }) => {
            penetration_sphere_vs_convex(radius, p0, view, scale, p1)
        }
        // Capsule / Box / ConvexMesh vs ConvexMesh
        (g_left, Geom::ConvexMesh { view, scale }) => {
            let c0 = g_left.as_convex()?;
            if !view.has_hull() {
                return None;
            }
            if let (Some(b0), Some(b1)) = (
                convex_world_bounds(c0, p0, 0.0),
                view.world_bounds(scale, p1),
            ) {
                if !b0.overlaps(&b1) {
                    return None;
                }
            }
            let sa = SupportShape::from_convex(c0, p0, 0.0);
            let sb = SupportShape::from_convex(ConvexGeom::ConvexMesh { view, scale }, p1, 0.0);
            gjk_epa_penetration(sa, sb)
        }
        // Any bounded convex primitive vs TriangleMesh
        (g_left, Geom::TriangleMesh { view, scale, .. }) => {
            let c0 = g_left.as_convex()?;
            if !view.has_mesh() {
                return None;
            }
            let b0 = convex_world_bounds(c0, p0, 0.0)?;
            if let Some(b1) = view.world_bounds(scale, p1, false) {
                if !b0.overlaps(&b1) {
                    return None;
                }
            }
            let mut candidates: Vec<[[f32; 3]; 3]> = Vec::new();
            for tri_idx in 0..view.nb_tris {
                let Some((tri, _)) = view.world_triangle(tri_idx, scale, p1) else {
                    continue;
                };
                if b0.overlaps(&PxBounds3::from_triangle(tri)) {
                    candidates.push(tri);
                }
            }
            compute_penetration_vs_triangles(c0, p0, &candidates)
        }
        // Any bounded convex primitive vs HeightField
        (
            g_left,
            Geom::HeightField {
                view,
                height_scale,
                row_scale,
                column_scale,
                ..
            },
        ) => {
            let c0 = g_left.as_convex()?;
            if !view.has_samples() {
                return None;
            }
            let b0 = convex_world_bounds(c0, p0, 0.0)?;
            let (r_lo, r_hi, c_lo, c_hi) =
                view.cell_range_for_world_bounds(b0, row_scale, column_scale, p1)?;
            let mut candidates: Vec<[[f32; 3]; 3]> = Vec::new();
            for r in r_lo..=r_hi {
                for c in c_lo..=c_hi {
                    let (t0, t1) =
                        view.cell_triangles(r, c, height_scale, row_scale, column_scale, p1);
                    if let Some((_, tri)) = t0 {
                        if b0.overlaps(&PxBounds3::from_triangle(tri)) {
                            candidates.push(tri);
                        }
                    }
                    if let Some((_, tri)) = t1 {
                        if b0.overlaps(&PxBounds3::from_triangle(tri)) {
                            candidates.push(tri);
                        }
                    }
                }
            }
            compute_penetration_vs_triangles(c0, p0, &candidates)
        }
        _ => None,
    }
}

/// Closed-form analytical sweep of sphere `(center, r_eff)` along `unit_dir` up to `max_dist`
/// against world triangle `tri`.
fn sweep_sphere_vs_triangle(
    unit_dir: [f32; 3],
    max_dist: f32,
    center: [f32; 3],
    r_eff: f32,
    tri: [[f32; 3]; 3],
    hit_flags: u16,
    double_sided: bool,
) -> Option<(f32, [f32; 3], [f32; 3], u16)> {
    let ng = v3_cross(v3_sub(tri[1], tri[0]), v3_sub(tri[2], tri[0]));
    let ng_len = v3_len(ng);
    if ng_len <= 1e-12 {
        return None;
    }
    let tri_n = v3_scale(ng, 1.0 / ng_len);
    let dn = v3_dot(unit_dir, tri_n);
    if !double_sided && dn >= 0.0 {
        return None;
    }

    let is_mtd = (hit_flags & PX_HIT_MTD) != 0;
    let assume_no_overlap = (hit_flags & PX_HIT_ASSUME_NO_INITIAL_OVERLAP) != 0;

    if is_mtd || !assume_no_overlap {
        let (cp, _) = closest_point_on_triangle(tri[0], tri[1], tri[2], center);
        let delta = v3_sub(center, cp);
        let d2 = v3_len_sq(delta);
        if d2 <= r_eff * r_eff {
            if is_mtd {
                let (n, depth) = if d2 > 1e-12 {
                    let d = d2.sqrt();
                    (v3_scale(delta, 1.0 / d), (r_eff - d).max(0.0))
                } else {
                    let n = if dn <= 0.0 { tri_n } else { v3_neg(tri_n) };
                    (n, r_eff.max(0.0))
                };
                return Some((
                    -depth,
                    n,
                    cp,
                    PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
                ));
            }
            return Some((
                0.0,
                v3_neg(unit_dir),
                [0.0; 3],
                PX_HIT_DISTANCE | PX_HIT_NORMAL,
            ));
        }
    }

    if max_dist <= 0.0 {
        return None;
    }

    let mut best_t = max_dist;
    let mut best_hit: Option<(f32, [f32; 3], [f32; 3])> = None;

    // 1. Shifted face prism intersection.
    if dn < -1e-7 {
        let off = v3_scale(tri_n, r_eff);
        if let Some((t, _, _, _)) = ray_triangle(
            center,
            unit_dir,
            best_t,
            v3_add(tri[0], off),
            v3_add(tri[1], off),
            v3_add(tri[2], off),
            true,
        ) {
            let pos = v3_sub(v3_add(center, v3_scale(unit_dir, t)), off);
            best_t = t;
            best_hit = Some((t, tri_n, pos));
        }
    } else if double_sided && dn > 1e-7 {
        let neg_n = v3_neg(tri_n);
        let off = v3_scale(neg_n, r_eff);
        if let Some((t, _, _, _)) = ray_triangle(
            center,
            unit_dir,
            best_t,
            v3_add(tri[0], off),
            v3_add(tri[1], off),
            v3_add(tri[2], off),
            true,
        ) {
            let pos = v3_sub(v3_add(center, v3_scale(unit_dir, t)), off);
            best_t = t;
            best_hit = Some((t, neg_n, pos));
        }
    }

    // 2. Three edge capsules (which include the 3 vertex spheres).
    for (ea, eb) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
        if let Some(t) = ray_capsule(center, unit_dir, best_t, ea, eb, r_eff) {
            if t < best_t || best_hit.is_none() {
                let hit_c = v3_add(center, v3_scale(unit_dir, t));
                let (_, _, edge_pt) = dist_point_segment_sq(ea, eb, hit_c);
                let n = v3_norm_or(v3_sub(hit_c, edge_pt), v3_neg(unit_dir));
                best_t = t;
                best_hit = Some((t, n, edge_pt));
            }
        }
    }

    best_hit.map(|(t, n, pos)| (t, n, pos, PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION))
}

/// Sweep any bounded convex primitive `g0` at `p0` against a single world triangle `tri`.
unsafe fn sweep_convex_vs_triangle(
    unit_dir: [f32; 3],
    max_dist: f32,
    g0: ConvexGeom,
    p0: PxTransform,
    tri: [[f32; 3]; 3],
    hit_flags: u16,
    inflation: f32,
    double_sided: bool,
) -> Option<(f32, [f32; 3], [f32; 3], u16)> {
    let infl = inflation.max(0.0);
    if let ConvexGeom::Sphere { radius } = g0 {
        return sweep_sphere_vs_triangle(
            unit_dir,
            max_dist,
            p0.p,
            radius + infl,
            tri,
            hit_flags,
            double_sided,
        );
    }

    let ng = v3_cross(v3_sub(tri[1], tri[0]), v3_sub(tri[2], tri[0]));
    let ng_len = v3_len(ng);
    if ng_len <= 1e-12 {
        return None;
    }
    let tri_n = v3_scale(ng, 1.0 / ng_len);
    if !double_sided && v3_dot(unit_dir, tri_n) >= 0.0 {
        return None;
    }

    let is_mtd = (hit_flags & PX_HIT_MTD) != 0;
    let assume_no_overlap = (hit_flags & PX_HIT_ASSUME_NO_INITIAL_OVERLAP) != 0;
    let shape_a = SupportShape::from_convex(g0, p0, infl);
    let shape_b = SupportShape::from_triangle(tri);

    if is_mtd || !assume_no_overlap {
        let initial_pen = if infl == 0.0 {
            penetration_convex_vs_triangle(g0, p0, tri)
        } else {
            gjk_epa_penetration(shape_a, shape_b)
        };
        if let Some((mtd_dir, depth)) = initial_pen {
            if is_mtd {
                let pos = shape_b.support(mtd_dir);
                return Some((
                    -depth,
                    mtd_dir,
                    pos,
                    PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
                ));
            }
            return Some((
                0.0,
                v3_neg(unit_dir),
                [0.0; 3],
                PX_HIT_DISTANCE | PX_HIT_NORMAL,
            ));
        }
    }

    if max_dist <= 0.0 {
        return None;
    }

    let (dist, mut normal, pos) = gjk_raycast_convex(shape_a, shape_b, unit_dir, max_dist)?;
    if v3_dot(normal, unit_dir) > 0.0 {
        normal = v3_neg(normal);
    }
    Some((
        dist,
        normal,
        pos,
        PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
    ))
}

/// Sweep analytic `g0` along `unit_dir` up to `max_dist` against `g1`.
unsafe fn sweep_analytic(
    unit_dir: [f32; 3],
    max_dist: f32,
    g0: AnalyticGeom,
    p0: PxTransform,
    g1: AnalyticGeom,
    p1: PxTransform,
    hit_flags: u16,
    inflation: f32,
) -> Option<(f32, [f32; 3], [f32; 3], u16)> {
    let infl = inflation.max(0.0);
    if matches!(g0, AnalyticGeom::Plane) {
        return None;
    }
    let is_mtd = (hit_flags & PX_HIT_MTD) != 0;
    let assume_no_overlap = (hit_flags & PX_HIT_ASSUME_NO_INITIAL_OVERLAP) != 0;

    // Inflated version of g0 for overlap/MTD checks when inflation > 0.
    let g0_infl = match g0 {
        AnalyticGeom::Sphere { radius } => AnalyticGeom::Sphere {
            radius: radius + infl,
        },
        AnalyticGeom::Capsule {
            radius,
            half_height,
        } => AnalyticGeom::Capsule {
            radius: radius + infl,
            half_height,
        },
        AnalyticGeom::Box { half_extents } => AnalyticGeom::Box {
            half_extents: [
                half_extents[0] + infl,
                half_extents[1] + infl,
                half_extents[2] + infl,
            ],
        },
        AnalyticGeom::Plane => AnalyticGeom::Plane,
    };

    // 1. Handle Plane targets analytically (matches GuSweepSharedTests.cpp).
    if matches!(g1, AnalyticGeom::Plane) {
        let pl = WorldPlane::from_pose(p1);
        let (extreme_pt, extreme_dist) = match g0 {
            AnalyticGeom::Sphere { radius } => {
                let pt = v3_sub(p0.p, v3_scale(pl.n, radius + infl));
                (pt, pl.distance(pt))
            }
            AnalyticGeom::Capsule {
                radius,
                half_height,
            } => {
                let (c0, c1) = capsule_segment(p0, half_height);
                let d0 = pl.distance(c0);
                let d1 = pl.distance(c1);
                let end = if d0 <= d1 { c0 } else { c1 };
                let pt = v3_sub(end, v3_scale(pl.n, radius + infl));
                (pt, pl.distance(pt))
            }
            AnalyticGeom::Box { half_extents } => {
                let corners = obb_corners(p0, half_extents);
                let mut best = corners[0];
                let mut best_d = pl.distance(best);
                for c in corners.iter().skip(1) {
                    let d = pl.distance(*c);
                    if d < best_d {
                        best_d = d;
                        best = *c;
                    }
                }
                let pt = v3_sub(best, v3_scale(pl.n, infl));
                (pt, pl.distance(pt))
            }
            AnalyticGeom::Plane => return None,
        };

        if extreme_dist <= 0.0 {
            if is_mtd {
                let pos = v3_sub(extreme_pt, v3_scale(pl.n, extreme_dist));
                return Some((
                    extreme_dist,
                    pl.n,
                    pos,
                    PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
                ));
            }
            if !assume_no_overlap {
                return Some((
                    0.0,
                    v3_neg(unit_dir),
                    [0.0; 3],
                    PX_HIT_DISTANCE | PX_HIT_NORMAL,
                ));
            }
        }

        let dn = v3_dot(unit_dir, pl.n);
        if dn >= -1e-7 {
            return None;
        }
        let t = -extreme_dist / dn;
        if t < 0.0 || t > max_dist {
            return None;
        }
        let pos = v3_add(extreme_pt, v3_scale(unit_dir, t));
        return Some((
            t,
            pl.n,
            pos,
            PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
        ));
    }

    // 2. Check initial overlap for convex-vs-convex pairs.
    if is_mtd || !assume_no_overlap {
        if let Some((mtd_dir, depth)) = compute_penetration_analytic(g0_infl, p0, g1, p1) {
            if is_mtd {
                let shape_b = SupportShape::from_analytic(g1, p1, 0.0)?;
                let pos = shape_b.support(mtd_dir);
                return Some((
                    -depth,
                    mtd_dir,
                    pos,
                    PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
                ));
            }
            return Some((
                0.0,
                v3_neg(unit_dir),
                [0.0; 3],
                PX_HIT_DISTANCE | PX_HIT_NORMAL,
            ));
        }
    }

    if max_dist <= 0.0 {
        return None;
    }

    // 3. Exact analytical fast paths for Sphere vs Sphere and Sphere vs Capsule.
    match (g0, g1) {
        (AnalyticGeom::Sphere { radius: r0 }, AnalyticGeom::Sphere { radius: r1 }) => {
            let (t, hit_c) = ray_sphere(p0.p, unit_dir, max_dist, p1.p, r0 + r1 + infl)?;
            let n = v3_norm_or(v3_sub(hit_c, p1.p), v3_neg(unit_dir));
            let pos = v3_add(p1.p, v3_scale(n, r1));
            return Some((
                t,
                n,
                pos,
                PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
            ));
        }
        (
            AnalyticGeom::Sphere { radius: r0 },
            AnalyticGeom::Capsule {
                radius: r1,
                half_height,
            },
        ) => {
            let (c0, c1) = capsule_segment(p1, half_height);
            let t = ray_capsule(p0.p, unit_dir, max_dist, c0, c1, r0 + r1 + infl)?;
            let hit_c = v3_add(p0.p, v3_scale(unit_dir, t));
            let (_, _, seg_pt) = dist_point_segment_sq(c0, c1, hit_c);
            let n = v3_norm_or(v3_sub(hit_c, seg_pt), v3_neg(unit_dir));
            let pos = v3_add(seg_pt, v3_scale(n, r1));
            return Some((
                t,
                n,
                pos,
                PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
            ));
        }
        (
            AnalyticGeom::Capsule {
                radius: r0,
                half_height,
            },
            AnalyticGeom::Sphere { radius: r1 },
        ) => {
            let (c0, c1) = capsule_segment(p0, half_height);
            let t = ray_capsule(p1.p, v3_neg(unit_dir), max_dist, c0, c1, r0 + r1 + infl)?;
            let rel_sphere = v3_add(p1.p, v3_scale(v3_neg(unit_dir), t));
            let (_, _, seg_pt) = dist_point_segment_sq(c0, c1, rel_sphere);
            // Normal points out of static sphere g1 towards swept capsule g0.
            let n = v3_norm_or(v3_sub(seg_pt, rel_sphere), v3_neg(unit_dir));
            let pos = v3_add(p1.p, v3_scale(n, r1));
            return Some((
                t,
                n,
                pos,
                PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
            ));
        }
        _ => {}
    }

    // 4. General convex-vs-convex sweep via GJK Raycast (Sphere/Capsule/Box vs Sphere/Capsule/Box).
    let shape_a = SupportShape::from_analytic(g0, p0, infl)?;
    let shape_b = SupportShape::from_analytic(g1, p1, 0.0)?;
    let (dist, normal, pos) = gjk_raycast_convex(shape_a, shape_b, unit_dir, max_dist)?;
    Some((
        dist,
        normal,
        pos,
        PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
    ))
}

/// Complete sweep test across all 7 PhysX 3.4 geometry types.
/// Returns `Some((dist, normal, pos, flags, face_index))`.
unsafe fn sweep_geom(
    unit_dir: [f32; 3],
    max_dist: f32,
    g0: Geom,
    p0: PxTransform,
    g1: Geom,
    p1: PxTransform,
    hit_flags: u16,
    inflation: f32,
) -> Option<(f32, [f32; 3], [f32; 3], u16, u32)> {
    if let (Some(a0), Some(a1)) = (g0.as_analytic(), g1.as_analytic()) {
        let (d, n, pos, f) = sweep_analytic(unit_dir, max_dist, a0, p0, a1, p1, hit_flags, inflation)?;
        return Some((d, n, pos, f, EOL));
    }

    let c0 = g0.as_convex()?;
    let infl = inflation.max(0.0);
    let is_mtd = (hit_flags & PX_HIT_MTD) != 0;
    let assume_no_overlap = (hit_flags & PX_HIT_ASSUME_NO_INITIAL_OVERLAP) != 0;

    match g1 {
        // ConvexMesh swept against Plane
        Geom::Plane => {
            let ConvexGeom::ConvexMesh { view, scale } = c0 else {
                return None;
            };
            let pl = WorldPlane::from_pose(p1);
            let mut best = view.world_vertex(0, scale, p0);
            let mut best_d = pl.distance(best);
            for i in 1..view.nb_verts {
                let v = view.world_vertex(i, scale, p0);
                let d = pl.distance(v);
                if d < best_d {
                    best_d = d;
                    best = v;
                }
            }
            let extreme_pt = v3_sub(best, v3_scale(pl.n, infl));
            let extreme_dist = pl.distance(extreme_pt);
            if extreme_dist <= 0.0 {
                if is_mtd {
                    let pos = v3_sub(extreme_pt, v3_scale(pl.n, extreme_dist));
                    return Some((
                        extreme_dist,
                        pl.n,
                        pos,
                        PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
                        EOL,
                    ));
                }
                if !assume_no_overlap {
                    return Some((
                        0.0,
                        v3_neg(unit_dir),
                        [0.0; 3],
                        PX_HIT_DISTANCE | PX_HIT_NORMAL,
                        EOL,
                    ));
                }
            }
            let dn = v3_dot(unit_dir, pl.n);
            if dn >= -1e-7 {
                return None;
            }
            let t = -extreme_dist / dn;
            if t < 0.0 || t > max_dist {
                return None;
            }
            let pos = v3_add(extreme_pt, v3_scale(unit_dir, t));
            Some((
                t,
                pl.n,
                pos,
                PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
                EOL,
            ))
        }
        // Any convex swept against ConvexMesh (or ConvexMesh swept against Sphere/Capsule/Box)
        Geom::Sphere { .. }
        | Geom::Capsule { .. }
        | Geom::Box { .. }
        | Geom::ConvexMesh { .. } => {
            let c1 = g1.as_convex()?;
            let shape_a = SupportShape::from_convex(c0, p0, infl);
            let shape_b = SupportShape::from_convex(c1, p1, 0.0);

            if is_mtd || !assume_no_overlap {
                let pen = if infl == 0.0 {
                    compute_penetration_geom(g0, p0, g1, p1)
                } else {
                    gjk_epa_penetration(shape_a, shape_b)
                };
                if let Some((mtd_dir, depth)) = pen {
                    if is_mtd {
                        let pos = shape_b.support(mtd_dir);
                        return Some((
                            -depth,
                            mtd_dir,
                            pos,
                            PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
                            EOL,
                        ));
                    }
                    return Some((
                        0.0,
                        v3_neg(unit_dir),
                        [0.0; 3],
                        PX_HIT_DISTANCE | PX_HIT_NORMAL,
                        EOL,
                    ));
                }
            }

            if max_dist <= 0.0 {
                return None;
            }
            let (dist, normal, pos) = gjk_raycast_convex(shape_a, shape_b, unit_dir, max_dist)?;
            Some((
                dist,
                normal,
                pos,
                PX_HIT_DISTANCE | PX_HIT_NORMAL | PX_HIT_POSITION,
                EOL,
            ))
        }
        // Any convex swept against TriangleMesh
        Geom::TriangleMesh {
            view,
            scale,
            mesh_flags,
        } => {
            if !view.has_mesh() {
                return None;
            }
            let double_sided = (hit_flags & PX_HIT_MESH_BOTH_SIDES) != 0
                || (mesh_flags & PX_MESH_GEOM_DOUBLE_SIDED) != 0;
            let any_hit = (hit_flags & PX_HIT_MESH_ANY) != 0;

            let b0 = convex_world_bounds(c0, p0, infl)?;
            let mut swept_b = b0;
            let end_disp = v3_scale(unit_dir, max_dist);
            swept_b.include(v3_add(b0.minimum, end_disp));
            swept_b.include(v3_add(b0.maximum, end_disp));

            if let Some(b1) = view.world_bounds(scale, p1, false) {
                if !swept_b.overlaps(&b1) {
                    return None;
                }
            }

            let mut best_dist = max_dist;
            let mut best: Option<(f32, [f32; 3], [f32; 3], u16, u32)> = None;
            for tri_idx in 0..view.nb_tris {
                let Some((tri, _)) = view.world_triangle(tri_idx, scale, p1) else {
                    continue;
                };
                if !swept_b.overlaps(&PxBounds3::from_triangle(tri)) {
                    continue;
                }
                let query_max = if best_dist > 0.0 { best_dist } else { 0.0 };
                if let Some((d, n, pos, fl)) = sweep_convex_vs_triangle(
                    unit_dir,
                    query_max,
                    c0,
                    p0,
                    tri,
                    hit_flags,
                    infl,
                    double_sided,
                ) {
                    let is_better = match best {
                        None => true,
                        Some((bd, _, _, _, _)) => d < bd,
                    };
                    if is_better {
                        best_dist = d.max(0.0);
                        best = Some((d, n, pos, fl, tri_idx as u32));
                        if any_hit {
                            break;
                        }
                    }
                }
            }
            best
        }
        // Any convex swept against HeightField
        Geom::HeightField {
            view,
            height_scale,
            row_scale,
            column_scale,
            flags,
        } => {
            if !view.has_samples() {
                return None;
            }
            let double_sided = (hit_flags & PX_HIT_MESH_BOTH_SIDES) != 0
                || (flags & PX_MESH_GEOM_DOUBLE_SIDED) != 0;
            let any_hit = (hit_flags & PX_HIT_MESH_ANY) != 0;

            let b0 = convex_world_bounds(c0, p0, infl)?;
            let mut swept_b = b0;
            let end_disp = v3_scale(unit_dir, max_dist);
            swept_b.include(v3_add(b0.minimum, end_disp));
            swept_b.include(v3_add(b0.maximum, end_disp));

            let (r_lo, r_hi, c_lo, c_hi) =
                view.cell_range_for_world_bounds(swept_b, row_scale, column_scale, p1)?;

            let mut best_dist = max_dist;
            let mut best: Option<(f32, [f32; 3], [f32; 3], u16, u32)> = None;
            'outer: for r in r_lo..=r_hi {
                for c in c_lo..=c_hi {
                    let (t0, t1) =
                        view.cell_triangles(r, c, height_scale, row_scale, column_scale, p1);
                    for entry in [t0, t1].into_iter().flatten() {
                        let (face_idx, tri) = entry;
                        if !swept_b.overlaps(&PxBounds3::from_triangle(tri)) {
                            continue;
                        }
                        let query_max = if best_dist > 0.0 { best_dist } else { 0.0 };
                        if let Some((d, n, pos, fl)) = sweep_convex_vs_triangle(
                            unit_dir,
                            query_max,
                            c0,
                            p0,
                            tri,
                            hit_flags,
                            infl,
                            double_sided,
                        ) {
                            let is_better = match best {
                                None => true,
                                Some((bd, _, _, _, _)) => d < bd,
                            };
                            if is_better {
                                best_dist = d.max(0.0);
                                best = Some((d, n, pos, fl, face_idx));
                                if any_hit {
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
            }
            best
        }
    }
}

// ---------------------------------------------------------------------------
// PxGeometryQuery & PxMeshQuery & PxTransformFromSegment exports
// ---------------------------------------------------------------------------

unsafe extern "win64" fn px_transform_from_segment(
    sret: *mut PxTransform,
    p0: *const [f32; 3],
    p1: *const [f32; 3],
    half_height: *mut f32,
) -> *mut PxTransform {
    let a = if p0.is_null() {
        [0.0, 0.0, 0.0]
    } else {
        std::ptr::read_unaligned(p0)
    };
    let b = if p1.is_null() {
        [0.0, 0.0, 0.0]
    } else {
        std::ptr::read_unaligned(p1)
    };
    let axis = v3_sub(b, a);
    let height = v3_len(axis);
    if !half_height.is_null() {
        std::ptr::write_unaligned(half_height, height * 0.5);
    }
    if !sret.is_null() {
        let mid = [
            (a[0] + b[0]) * 0.5,
            (a[1] + b[1]) * 0.5,
            (a[2] + b[2]) * 0.5,
        ];
        let q = if height < 1e-6 {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            let inv = 1.0 / height;
            shortest_rotation_quat([1.0, 0.0, 0.0], [axis[0] * inv, axis[1] * inv, axis[2] * inv])
        };
        std::ptr::write_unaligned(sret, PxTransform { q, p: mid });
    }
    sret
}

unsafe extern "win64" fn geom_get_world_bounds(
    sret: *mut PxBounds3,
    geom: *const c_void,
    pose_ptr: *const PxTransform,
    inflation: f32,
) -> *mut PxBounds3 {
    if sret.is_null() {
        return sret;
    }
    let pose = read_pose(pose_ptr);
    let infl = if inflation.is_finite() && inflation > 0.0 {
        inflation
    } else {
        1.0
    };
    let bounds = match read_geometry(geom) {
        Some(Geom::Sphere { radius }) => {
            let e = radius * infl;
            PxBounds3 {
                minimum: [pose.p[0] - e, pose.p[1] - e, pose.p[2] - e],
                maximum: [pose.p[0] + e, pose.p[1] + e, pose.p[2] + e],
            }
        }
        Some(Geom::Plane) => {
            let big = PX_MAX_BOUNDS_EXTENTS;
            let mut min_pt = [-big; 3];
            let mut max_pt = [big; 3];
            let pl = WorldPlane::from_pose(pose);
            let ax = [pl.n[0].abs(), pl.n[1].abs(), pl.n[2].abs()];
            let eps = 1e-6f32;
            let one_m = 1.0 - eps;
            for i in 0..3 {
                let i1 = (i + 1) % 3;
                let i2 = (i + 2) % 3;
                if ax[i] > one_m && ax[i1] < eps && ax[i2] < eps {
                    if pl.n[i] > 0.0 {
                        max_pt[i] = -pl.d;
                    } else {
                        min_pt[i] = pl.d;
                    }
                    break;
                }
            }
            PxBounds3 {
                minimum: min_pt,
                maximum: max_pt,
            }
            .scale_inflation(infl)
        }
        Some(Geom::Capsule {
            radius,
            half_height,
        }) => {
            let d = quat_basis(pose.q)[0];
            let mut ext = [0.0f32; 3];
            for i in 0..3 {
                ext[i] = (d[i].abs() * half_height + radius) * infl;
            }
            PxBounds3 {
                minimum: v3_sub(pose.p, ext),
                maximum: v3_add(pose.p, ext),
            }
        }
        Some(Geom::Box { half_extents: he }) => {
            let b = quat_basis(pose.q);
            let mut ext = [0.0f32; 3];
            for i in 0..3 {
                ext[i] = ((b[0][i] * he[0]).abs()
                    + (b[1][i] * he[1]).abs()
                    + (b[2][i] * he[2]).abs())
                    * infl;
            }
            PxBounds3 {
                minimum: v3_sub(pose.p, ext),
                maximum: v3_add(pose.p, ext),
            }
        }
        Some(Geom::ConvexMesh { view, scale }) => view
            .world_bounds(scale, pose)
            .map(|b| b.scale_inflation(infl))
            .unwrap_or_else(PxBounds3::empty),
        Some(Geom::TriangleMesh {
            view,
            scale,
            mesh_flags,
        }) => {
            let tight = (mesh_flags & PX_MESH_GEOM_TIGHT_BOUNDS) != 0;
            view.world_bounds(scale, pose, tight)
                .map(|b| b.scale_inflation(infl))
                .unwrap_or_else(PxBounds3::empty)
        }
        Some(Geom::HeightField {
            view,
            height_scale,
            row_scale,
            column_scale,
            ..
        }) => view
            .world_bounds(height_scale, row_scale, column_scale, pose)
            .map(|b| b.scale_inflation(infl))
            .unwrap_or_else(PxBounds3::empty),
        None => PxBounds3::empty(),
    };
    std::ptr::write_unaligned(sret, bounds);
    sret
}
crate::win64_bridge!(fn geom_get_world_bounds(*mut PxBounds3, *const c_void, *const PxTransform, f32) -> *mut PxBounds3);

/// Returns squared distance between `point` and `geom` at `pose` (0.0 if inside, -1.0 if invalid),
/// matching `PxGeometryQuery::pointDistance` in `GuGeometryQuery.cpp`.
unsafe extern "win64" fn geom_point_distance(
    point: *const [f32; 3],
    geom: *const c_void,
    pose_ptr: *const PxTransform,
    closest_point: *mut [f32; 3],
) -> f32 {
    if point.is_null() {
        return -1.0;
    }
    let pt = std::ptr::read_unaligned(point);
    let pose = read_pose(pose_ptr);
    match read_geometry(geom) {
        Some(Geom::Sphere { radius }) => {
            let delta = v3_sub(pt, pose.p);
            let d = v3_len(delta);
            if d <= radius {
                return 0.0;
            }
            if !closest_point.is_null() {
                let cp = v3_add(pose.p, v3_scale(delta, radius / d));
                std::ptr::write_unaligned(closest_point, cp);
            }
            (d - radius) * (d - radius)
        }
        Some(Geom::Capsule {
            radius,
            half_height,
        }) => {
            let (p0, p1) = capsule_segment(pose, half_height);
            let (sq_dist, _, seg_cp) = dist_point_segment_sq(p0, p1, pt);
            if sq_dist <= radius * radius {
                return 0.0;
            }
            let d = sq_dist.sqrt();
            if !closest_point.is_null() {
                let dir = v3_norm_or(v3_sub(pt, seg_cp), [1.0, 0.0, 0.0]);
                std::ptr::write_unaligned(closest_point, v3_add(seg_cp, v3_scale(dir, radius)));
            }
            (d - radius) * (d - radius)
        }
        Some(Geom::Box { half_extents }) => {
            let (sq_dist, local_cp) = dist_point_obb_sq(pt, pose, half_extents);
            if !closest_point.is_null() && sq_dist != 0.0 {
                std::ptr::write_unaligned(closest_point, pose_transform(pose, local_cp));
            }
            sq_dist
        }
        Some(Geom::Plane) => {
            let pl = WorldPlane::from_pose(pose);
            let d = pl.distance(pt);
            if d <= 0.0 {
                return 0.0;
            }
            if !closest_point.is_null() {
                std::ptr::write_unaligned(closest_point, v3_sub(pt, v3_scale(pl.n, d)));
            }
            d * d
        }
        Some(Geom::ConvexMesh { view, scale }) => {
            let Some((sq_dist, cp)) = point_distance_convex_mesh(pt, view, scale, pose) else {
                return -1.0;
            };
            if sq_dist == 0.0 {
                return 0.0;
            }
            if !closest_point.is_null() {
                std::ptr::write_unaligned(closest_point, cp);
            }
            sq_dist
        }
        Some(Geom::TriangleMesh { view, scale, .. }) => {
            if !view.has_mesh() {
                return -1.0;
            }
            let mut best_sq = f32::MAX;
            let mut best_cp = pt;
            let mut tested = false;
            for tri_idx in 0..view.nb_tris {
                let Some((tri, _)) = view.world_triangle(tri_idx, scale, pose) else {
                    continue;
                };
                let (cp, _) = closest_point_on_triangle(tri[0], tri[1], tri[2], pt);
                let d2 = v3_len_sq(v3_sub(pt, cp));
                tested = true;
                if d2 < best_sq {
                    best_sq = d2;
                    best_cp = cp;
                    if best_sq == 0.0 {
                        break;
                    }
                }
            }
            if !tested {
                return -1.0;
            }
            if !closest_point.is_null() {
                std::ptr::write_unaligned(closest_point, best_cp);
            }
            best_sq
        }
        Some(Geom::HeightField {
            view,
            height_scale,
            row_scale,
            column_scale,
            ..
        }) => {
            if !view.has_samples()
                || !row_scale.is_finite()
                || !column_scale.is_finite()
                || !height_scale.is_finite()
                || row_scale.abs() < 1e-12
                || column_scale.abs() < 1e-12
            {
                return -1.0;
            }
            let pt_loc = pose_transform_inv(pose, pt);
            let max_r = view.rows - 2;
            let max_c = view.cols - 2;
            let r_seed = ((pt_loc[0] / row_scale).floor() as isize).clamp(0, max_r as isize) as usize;
            let c_seed =
                ((pt_loc[2] / column_scale).floor() as isize).clamp(0, max_c as isize) as usize;

            let mut best_sq = f32::MAX;
            let mut best_cp = pt;
            let mut tested = false;

            let test_cell = |r: usize,
                             c: usize,
                             best_sq: &mut f32,
                             best_cp: &mut [f32; 3],
                             tested: &mut bool| {
                let (t0, t1) =
                    view.cell_triangles(r, c, height_scale, row_scale, column_scale, pose);
                for entry in [t0, t1].into_iter().flatten() {
                    let (_, tri) = entry;
                    let (cp, _) = closest_point_on_triangle(tri[0], tri[1], tri[2], pt);
                    let d2 = v3_len_sq(v3_sub(pt, cp));
                    *tested = true;
                    if d2 < *best_sq {
                        *best_sq = d2;
                        *best_cp = cp;
                    }
                }
            };

            // Seed upper bound from nearest cell in local XZ.
            test_cell(r_seed, c_seed, &mut best_sq, &mut best_cp, &mut tested);

            // Bound cell search window using exact local XZ lower bound.
            let (r_lo, r_hi, c_lo, c_hi) = if best_sq.is_finite() {
                let dist = best_sq.sqrt();
                let r_rad = ((dist / row_scale.abs()).ceil() as isize).saturating_add(1);
                let c_rad = ((dist / column_scale.abs()).ceil() as isize).saturating_add(1);
                let rs = r_seed as isize;
                let cs = c_seed as isize;
                (
                    rs.saturating_sub(r_rad).max(0) as usize,
                    rs.saturating_add(r_rad).min(max_r as isize) as usize,
                    cs.saturating_sub(c_rad).max(0) as usize,
                    cs.saturating_add(c_rad).min(max_c as isize) as usize,
                )
            } else {
                (0, max_r, 0, max_c)
            };

            for r in r_lo..=r_hi {
                let x0 = (r as f32) * row_scale;
                let x1 = ((r + 1) as f32) * row_scale;
                let dx = if pt_loc[0] < x0.min(x1) {
                    x0.min(x1) - pt_loc[0]
                } else if pt_loc[0] > x0.max(x1) {
                    pt_loc[0] - x0.max(x1)
                } else {
                    0.0
                };
                let dx2 = dx * dx;
                if dx2 >= best_sq {
                    continue;
                }
                for c in c_lo..=c_hi {
                    if r == r_seed && c == c_seed {
                        continue;
                    }
                    let z0 = (c as f32) * column_scale;
                    let z1 = ((c + 1) as f32) * column_scale;
                    let dz = if pt_loc[2] < z0.min(z1) {
                        z0.min(z1) - pt_loc[2]
                    } else if pt_loc[2] > z0.max(z1) {
                        pt_loc[2] - z0.max(z1)
                    } else {
                        0.0
                    };
                    if dx2 + dz * dz >= best_sq {
                        continue;
                    }
                    test_cell(r, c, &mut best_sq, &mut best_cp, &mut tested);
                }
            }

            if !tested {
                return -1.0;
            }
            if !closest_point.is_null() {
                std::ptr::write_unaligned(closest_point, best_cp);
            }
            best_sq
        }
        None => -1.0,
    }
}
crate::win64_bridge!(fn geom_point_distance(*const [f32; 3], *const c_void, *const PxTransform, *mut [f32; 3]) -> f32);

unsafe extern "win64" fn geom_compute_penetration(
    direction: *mut [f32; 3],
    depth: *mut f32,
    geom0: *const c_void,
    pose0: *const PxTransform,
    geom1: *const c_void,
    pose1: *const PxTransform,
) -> u8 {
    let (Some(g0), Some(g1)) = (read_geometry(geom0), read_geometry(geom1)) else {
        return 0;
    };
    let p0 = read_pose(pose0);
    let p1 = read_pose(pose1);
    match compute_penetration_geom(g0, p0, g1, p1) {
        Some((dir, dep)) => {
            if !direction.is_null() {
                std::ptr::write_unaligned(direction, dir);
            }
            if !depth.is_null() {
                std::ptr::write_unaligned(depth, dep);
            }
            1
        }
        None => 0,
    }
}

unsafe extern "win64" fn geom_overlap(
    geom0: *const c_void,
    pose0: *const PxTransform,
    geom1: *const c_void,
    pose1: *const PxTransform,
) -> u8 {
    let (Some(g0), Some(g1)) = (read_geometry(geom0), read_geometry(geom1)) else {
        return 0;
    };
    let p0 = read_pose(pose0);
    let p1 = read_pose(pose1);
    overlap_geom(g0, p0, g1, p1) as u8
}

/// Writes one `PxRaycastHit` into `dst`, preserving `actor`/`shape` fields.
#[inline]
unsafe fn write_raycast_hit(
    dst: *mut PxRaycastHit,
    face_index: u32,
    out_flags: u16,
    position: [f32; 3],
    normal: [f32; 3],
    distance: f32,
    u: f32,
    v: f32,
) {
    let mut hit = std::ptr::read_unaligned(dst);
    hit.face_index = face_index;
    hit.flags = out_flags;
    hit.position = position;
    hit.normal = normal;
    hit.distance = distance;
    hit.u = u;
    hit.v = v;
    std::ptr::write_unaligned(dst, hit);
}

#[derive(Clone, Copy)]
struct TriRayHit {
    face_index: u32,
    t: f32,
    u: f32,
    v: f32,
    normal: [f32; 3],
}

/// Finalizes single-hit or multi-hit triangle raycast results into `ray_hits[0..max_hits]`.
unsafe fn emit_triangle_ray_hits(
    origin: [f32; 3],
    unit_dir: [f32; 3],
    hit_flags: u16,
    max_hits: u32,
    ray_hits: *mut PxRaycastHit,
    mut hits: Vec<TriRayHit>,
) -> u32 {
    if hits.is_empty() {
        return 0;
    }
    let multiple = (hit_flags & PX_HIT_MESH_MULTIPLE) != 0 && max_hits > 1;
    hits.sort_by(|a, b| a.t.total_cmp(&b.t));
    let count = if multiple {
        hits.len().min(max_hits as usize)
    } else {
        1
    };
    let want_pos = (hit_flags & PX_HIT_POSITION) != 0;
    let want_norm = (hit_flags & PX_HIT_NORMAL) != 0;
    let want_uv = (hit_flags & PX_HIT_UV) != 0;
    let mut out_flags = PX_HIT_DISTANCE | PX_HIT_FACE_INDEX;
    if want_pos {
        out_flags |= PX_HIT_POSITION;
    }
    if want_norm {
        out_flags |= PX_HIT_NORMAL;
    }
    if want_uv {
        out_flags |= PX_HIT_UV;
    }
    for (i, h) in hits.into_iter().take(count).enumerate() {
        let pos = if want_pos {
            v3_add(origin, v3_scale(unit_dir, h.t))
        } else {
            [0.0; 3]
        };
        let norm = if want_norm { h.normal } else { [0.0; 3] };
        let (u, v) = if want_uv { (h.u, h.v) } else { (0.0, 0.0) };
        write_raycast_hit(
            ray_hits.add(i),
            h.face_index,
            out_flags,
            pos,
            norm,
            h.t,
            u,
            v,
        );
    }
    count as u32
}

unsafe extern "win64" fn geom_raycast(
    origin_ptr: *const [f32; 3],
    unit_dir_ptr: *const [f32; 3],
    geom: *const c_void,
    pose_ptr: *const PxTransform,
    max_dist: f32,
    hit_flags: u16,
    max_hits: u32,
    ray_hits: *mut PxRaycastHit,
) -> u32 {
    if origin_ptr.is_null()
        || unit_dir_ptr.is_null()
        || ray_hits.is_null()
        || max_hits == 0
        || !max_dist.is_finite()
        || max_dist < 0.0
    {
        return 0;
    }
    let origin = std::ptr::read_unaligned(origin_ptr);
    let unit_dir = std::ptr::read_unaligned(unit_dir_ptr);
    let pose = read_pose(pose_ptr);

    let Some(g) = read_geometry(geom) else {
        return 0;
    };

    match g {
        Geom::Sphere { radius } => {
            let Some((t, hit_pos)) = ray_sphere(origin, unit_dir, max_dist, pose.p, radius) else {
                return 0;
            };
            let mut flags = PX_HIT_DISTANCE | PX_HIT_POSITION;
            let n = if (hit_flags & PX_HIT_NORMAL) != 0 {
                flags |= PX_HIT_NORMAL;
                if t == 0.0 {
                    v3_neg(unit_dir)
                } else {
                    v3_norm_or(v3_sub(hit_pos, pose.p), v3_neg(unit_dir))
                }
            } else {
                [0.0; 3]
            };
            write_raycast_hit(ray_hits, EOL, flags, hit_pos, n, t, 0.0, 0.0);
            1
        }
        Geom::Plane => {
            let pl = WorldPlane::from_pose(pose);
            let dn = v3_dot(unit_dir, pl.n);
            // PhysX raycast_plane performs backface culling (dn >= 0 misses).
            if dn >= -1e-7 {
                return 0;
            }
            let t = -pl.distance(origin) / dn;
            if t < 0.0 || t > max_dist {
                return 0;
            }
            let hit_pos = v3_add(origin, v3_scale(unit_dir, t));
            write_raycast_hit(
                ray_hits,
                EOL,
                PX_HIT_DISTANCE | PX_HIT_POSITION | PX_HIT_NORMAL,
                hit_pos,
                pl.n,
                t,
                0.0,
                0.0,
            );
            1
        }
        Geom::Capsule {
            radius,
            half_height,
        } => {
            let (p0, p1) = capsule_segment(pose, half_height);
            let Some(t) = ray_capsule(origin, unit_dir, max_dist, p0, p1, radius) else {
                return 0;
            };
            let hit_pos = v3_add(origin, v3_scale(unit_dir, t));
            let mut flags = PX_HIT_DISTANCE | PX_HIT_POSITION;
            let n = if (hit_flags & PX_HIT_NORMAL) != 0 {
                flags |= PX_HIT_NORMAL;
                if t == 0.0 {
                    v3_neg(unit_dir)
                } else {
                    let (_, _, seg_cp) = dist_point_segment_sq(p0, p1, hit_pos);
                    v3_norm_or(v3_sub(hit_pos, seg_cp), v3_neg(unit_dir))
                }
            } else {
                [0.0; 3]
            };
            write_raycast_hit(ray_hits, EOL, flags, hit_pos, n, t, 0.0, 0.0);
            1
        }
        Geom::Box { half_extents: he } => {
            let local_orig = pose_transform_inv(pose, origin);
            let local_dir = quat_rotate_inv(pose.q, unit_dir);
            let Some((t, local_impact, axis)) =
                ray_aabb(v3_neg(he), he, local_orig, local_dir)
            else {
                return 0;
            };
            if t > max_dist {
                return 0;
            }
            let mut flags = PX_HIT_DISTANCE;
            let hit_pos = if (hit_flags & PX_HIT_POSITION) != 0 {
                flags |= PX_HIT_POSITION;
                if t == 0.0 {
                    origin
                } else {
                    pose_transform(pose, local_impact)
                }
            } else {
                [0.0; 3]
            };
            let n = if (hit_flags & PX_HIT_NORMAL) != 0 {
                flags |= PX_HIT_NORMAL;
                if t == 0.0 {
                    v3_neg(unit_dir)
                } else {
                    let mut ln = [0.0f32; 3];
                    ln[axis] = if local_impact[axis] > 0.0 { 1.0 } else { -1.0 };
                    quat_rotate(pose.q, ln)
                }
            } else {
                [0.0; 3]
            };
            write_raycast_hit(ray_hits, EOL, flags, hit_pos, n, t, 0.0, 0.0);
            1
        }
        Geom::ConvexMesh { view, scale } => {
            if !view.has_hull() || view.nb_polys == 0 || view.polygons.is_null() {
                return 0;
            }
            // Cyrus-Beck convex polytope ray-slab clipping over all world-space polygon planes.
            let mut t_near = 0.0f32;
            let mut t_far = max_dist;
            let mut hit_face: Option<u32> = None;
            let mut hit_normal = v3_neg(unit_dir);
            let mut any_plane = false;

            for i in 0..view.nb_polys {
                let (plane, _, _) = view.polygon(i);
                let Some(pl) = scale.transform_plane_to_world(pose, plane) else {
                    continue;
                };
                any_plane = true;
                let num = pl.distance(origin);
                let den = v3_dot(pl.n, unit_dir);
                if den.abs() <= 1e-9 {
                    if num > 1e-6 {
                        return 0;
                    }
                } else {
                    let t = -num / den;
                    if den < 0.0 {
                        if t > t_near {
                            t_near = t;
                            hit_face = Some(i as u32);
                            hit_normal = pl.n;
                        }
                    } else if t < t_far {
                        t_far = t;
                    }
                    if t_near > t_far + 1e-6 {
                        return 0;
                    }
                }
            }
            if !any_plane || t_near > max_dist || t_far < 0.0 || t_near > t_far + 1e-6 {
                return 0;
            }
            let (t, face_idx, n) = match hit_face {
                Some(fi) => (t_near.clamp(0.0, max_dist), fi, hit_normal),
                None => (0.0, EOL, v3_neg(unit_dir)),
            };
            let mut out_flags = PX_HIT_DISTANCE;
            let hit_pos = if (hit_flags & PX_HIT_POSITION) != 0 {
                out_flags |= PX_HIT_POSITION;
                if t == 0.0 {
                    origin
                } else {
                    v3_add(origin, v3_scale(unit_dir, t))
                }
            } else {
                [0.0; 3]
            };
            let out_n = if (hit_flags & PX_HIT_NORMAL) != 0 {
                out_flags |= PX_HIT_NORMAL;
                n
            } else {
                [0.0; 3]
            };
            if face_idx != EOL {
                out_flags |= PX_HIT_FACE_INDEX;
            }
            write_raycast_hit(ray_hits, face_idx, out_flags, hit_pos, out_n, t, 0.0, 0.0);
            1
        }
        Geom::TriangleMesh {
            view,
            scale,
            mesh_flags,
        } => {
            if !view.has_mesh() {
                return 0;
            }
            if let Some(wb) = view.world_bounds(scale, pose, false) {
                if ray_aabb_slab(wb.minimum, wb.maximum, origin, unit_dir, max_dist).is_none() {
                    return 0;
                }
            }
            let double_sided = (hit_flags & PX_HIT_MESH_BOTH_SIDES) != 0
                || (mesh_flags & PX_MESH_GEOM_DOUBLE_SIDED) != 0;
            let multiple = (hit_flags & PX_HIT_MESH_MULTIPLE) != 0 && max_hits > 1;
            let any_hit = (hit_flags & PX_HIT_MESH_ANY) != 0;

            let mut best_t = max_dist;
            let mut hits: Vec<TriRayHit> = Vec::new();
            for tri_idx in 0..view.nb_tris {
                let Some((tri, _)) = view.world_triangle(tri_idx, scale, pose) else {
                    continue;
                };
                let limit = if multiple { max_dist } else { best_t };
                if let Some((t, u, v, normal)) =
                    ray_triangle(origin, unit_dir, limit, tri[0], tri[1], tri[2], double_sided)
                {
                    let h = TriRayHit {
                        face_index: tri_idx as u32,
                        t,
                        u,
                        v,
                        normal,
                    };
                    if multiple {
                        hits.push(h);
                    } else {
                        best_t = t;
                        hits.clear();
                        hits.push(h);
                        if any_hit {
                            break;
                        }
                    }
                }
            }
            emit_triangle_ray_hits(origin, unit_dir, hit_flags, max_hits, ray_hits, hits)
        }
        Geom::HeightField {
            view,
            height_scale,
            row_scale,
            column_scale,
            flags,
        } => {
            if !view.has_samples()
                || !row_scale.is_finite()
                || !column_scale.is_finite()
                || !height_scale.is_finite()
                || row_scale.abs() < 1e-12
                || column_scale.abs() < 1e-12
            {
                return 0;
            }
            let Some(lb) = view.local_bounds(height_scale, row_scale, column_scale, false) else {
                return 0;
            };
            let loc_orig = pose_transform_inv(pose, origin);
            let loc_dir = quat_rotate_inv(pose.q, unit_dir);
            let Some((t_enter, t_exit)) =
                ray_aabb_slab(lb.minimum, lb.maximum, loc_orig, loc_dir, max_dist)
            else {
                return 0;
            };

            let p_start = v3_add(loc_orig, v3_scale(loc_dir, t_enter));
            let p_end = v3_add(loc_orig, v3_scale(loc_dir, t_exit));
            let max_r = (view.rows - 2) as i64;
            let max_c = (view.cols - 2) as i64;

            let rf0 = p_start[0] / row_scale;
            let rf1 = p_end[0] / row_scale;
            let r_lo_i64 = (rf0.min(rf1).floor() as i64).saturating_sub(1).max(0);
            let r_hi_i64 = (rf0.max(rf1).floor() as i64).saturating_add(1).min(max_r);
            if r_lo_i64 > r_hi_i64 {
                return 0;
            }
            let r_lo = r_lo_i64 as usize;
            let r_hi = r_hi_i64 as usize;

            let double_sided = (hit_flags & PX_HIT_MESH_BOTH_SIDES) != 0
                || (flags & PX_MESH_GEOM_DOUBLE_SIDED) != 0;
            let multiple = (hit_flags & PX_HIT_MESH_MULTIPLE) != 0 && max_hits > 1;
            let any_hit = (hit_flags & PX_HIT_MESH_ANY) != 0;

            let mut best_t = max_dist;
            let mut hits: Vec<TriRayHit> = Vec::new();
            'outer: for r in r_lo..=r_hi {
                let x0 = (r as f32) * row_scale;
                let x1 = ((r + 1) as f32) * row_scale;
                let x_min = x0.min(x1) - 1e-4;
                let x_max = x0.max(x1) + 1e-4;

                let (tr0, tr1) = if loc_dir[0].abs() < 1e-12 {
                    if loc_orig[0] < x_min || loc_orig[0] > x_max {
                        continue;
                    }
                    (t_enter, t_exit)
                } else {
                    let inv = 1.0 / loc_dir[0];
                    let mut ta = (x_min - loc_orig[0]) * inv;
                    let mut tb = (x_max - loc_orig[0]) * inv;
                    if ta > tb {
                        std::mem::swap(&mut ta, &mut tb);
                    }
                    let lo = ta.max(t_enter);
                    let hi = tb.min(t_exit);
                    if lo > hi + 1e-5 {
                        continue;
                    }
                    (lo, hi)
                };

                let z0 = loc_orig[2] + loc_dir[2] * tr0;
                let z1 = loc_orig[2] + loc_dir[2] * tr1;
                let cf0 = z0 / column_scale;
                let cf1 = z1 / column_scale;
                let c_lo_i64 = (cf0.min(cf1).floor() as i64).saturating_sub(1).max(0);
                let c_hi_i64 = (cf0.max(cf1).floor() as i64).saturating_add(1).min(max_c);
                if c_lo_i64 > c_hi_i64 {
                    continue;
                }
                let c_lo = c_lo_i64 as usize;
                let c_hi = c_hi_i64 as usize;

                for c in c_lo..=c_hi {
                    let (t0, t1) =
                        view.cell_triangles(r, c, height_scale, row_scale, column_scale, pose);
                    for entry in [t0, t1].into_iter().flatten() {
                        let (face_index, tri) = entry;
                        let limit = if multiple { max_dist } else { best_t };
                        if let Some((t, u, v, normal)) = ray_triangle(
                            origin,
                            unit_dir,
                            limit,
                            tri[0],
                            tri[1],
                            tri[2],
                            double_sided,
                        ) {
                            let h = TriRayHit {
                                face_index,
                                t,
                                u,
                                v,
                                normal,
                            };
                            if multiple {
                                hits.push(h);
                            } else {
                                best_t = t;
                                hits.clear();
                                hits.push(h);
                                if any_hit {
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
            }
            emit_triangle_ray_hits(origin, unit_dir, hit_flags, max_hits, ray_hits, hits)
        }
    }
}
crate::win64_bridge!(fn geom_raycast(*const [f32; 3], *const [f32; 3], *const c_void, *const PxTransform, f32, u16, u32, *mut PxRaycastHit) -> u32);

unsafe extern "win64" fn geom_sweep(
    unit_dir_ptr: *const [f32; 3],
    max_dist: f32,
    geom0: *const c_void,
    pose0: *const PxTransform,
    geom1: *const c_void,
    pose1: *const PxTransform,
    sweep_hit: *mut PxSweepHit,
    hit_flags: u16,
    inflation: f32,
) -> u8 {
    if unit_dir_ptr.is_null()
        || sweep_hit.is_null()
        || !max_dist.is_finite()
        || max_dist < 0.0
    {
        return 0;
    }
    let (Some(g0), Some(g1)) = (read_geometry(geom0), read_geometry(geom1)) else {
        return 0;
    };
    let max_dist = max_dist.min(1e8);
    let unit_dir = std::ptr::read_unaligned(unit_dir_ptr);
    let p0 = read_pose(pose0);
    let p1 = read_pose(pose1);

    let Some((dist, normal, pos, flags, face_index)) =
        sweep_geom(unit_dir, max_dist, g0, p0, g1, p1, hit_flags, inflation)
    else {
        return 0;
    };

    let mut hit = std::ptr::read_unaligned(sweep_hit);
    hit.face_index = face_index;
    hit.flags = flags
        | if face_index != EOL {
            PX_HIT_FACE_INDEX
        } else {
            0
        };
    hit.distance = dist;
    hit.normal = normal;
    hit.position = pos;
    std::ptr::write_unaligned(sweep_hit, hit);
    1
}
crate::win64_bridge!(fn geom_sweep(*const [f32; 3], f32, *const c_void, *const PxTransform, *const c_void, *const PxTransform, *mut PxSweepHit, u16, f32) -> u8);

unsafe extern "win64" fn mesh_find_overlap_triangle_mesh(
    geom0: *const c_void,
    pose0: *const PxTransform,
    geom1: *const c_void,
    pose1: *const PxTransform,
    results: *mut u32,
    max_results: u32,
    start_index: u32,
    overflow: *mut u8,
) -> u32 {
    if !overflow.is_null() {
        std::ptr::write_unaligned(overflow, 0);
    }
    let Some(g0) = read_geometry(geom0).and_then(Geom::as_convex) else {
        return 0;
    };
    let Some(Geom::TriangleMesh { view, scale, .. }) = read_geometry(geom1) else {
        return 0;
    };
    if !view.has_mesh() {
        return 0;
    }
    let p0 = read_pose(pose0);
    let p1 = read_pose(pose1);
    let Some(b0) = convex_world_bounds(g0, p0, 0.0) else {
        return 0;
    };
    if let Some(b1) = view.world_bounds(scale, p1, false) {
        if !b0.overlaps(&b1) {
            return 0;
        }
    }

    let mut matched: u32 = 0;
    let mut written: u32 = 0;
    for tri_idx in 0..view.nb_tris {
        let Some((tri, _)) = view.world_triangle(tri_idx, scale, p1) else {
            continue;
        };
        if !b0.overlaps(&PxBounds3::from_triangle(tri)) {
            continue;
        }
        if overlap_convex_vs_triangle(g0, p0, tri) {
            if matched >= start_index {
                if written < max_results && !results.is_null() {
                    std::ptr::write_unaligned(results.add(written as usize), tri_idx as u32);
                    written += 1;
                } else {
                    if !overflow.is_null() {
                        std::ptr::write_unaligned(overflow, 1);
                    }
                    break;
                }
            }
            matched += 1;
        }
    }
    written
}

unsafe extern "win64" fn mesh_get_triangle(
    tri_geom: *const c_void,
    transform: *const PxTransform,
    tri_index: u32,
    triangle: *mut [f32; 9],
    vertex_indices: *mut [u32; 3],
    adjacency_indices: *mut [u32; 3],
) {
    let valid = match read_geometry(tri_geom) {
        Some(Geom::TriangleMesh { view, scale, .. }) => {
            let pose = read_pose(transform);
            view.world_triangle(tri_index as usize, scale, pose)
                .map(|(verts, idx)| (view, scale, verts, idx))
        }
        _ => None,
    };

    let Some((view, scale, verts, idx)) = valid else {
        if !triangle.is_null() {
            std::ptr::write_unaligned(triangle, [0.0; 9]);
        }
        if !vertex_indices.is_null() {
            std::ptr::write_unaligned(vertex_indices, [0; 3]);
        }
        if !adjacency_indices.is_null() {
            std::ptr::write_unaligned(adjacency_indices, [EOL; 3]);
        }
        return;
    };

    if !triangle.is_null() {
        std::ptr::write_unaligned(
            triangle,
            [
                verts[0][0],
                verts[0][1],
                verts[0][2],
                verts[1][0],
                verts[1][1],
                verts[1][2],
                verts[2][0],
                verts[2][1],
                verts[2][2],
            ],
        );
    }
    if !vertex_indices.is_null() {
        std::ptr::write_unaligned(vertex_indices, idx);
    }
    if !adjacency_indices.is_null() {
        let adj = view.adjacency(tri_index as usize, idx, scale.has_negative_determinant());
        std::ptr::write_unaligned(adjacency_indices, adj);
    }
}

unsafe extern "win64" fn mesh_sweep(
    unit_dir_ptr: *const [f32; 3],
    distance: f32,
    geom: *const c_void,
    pose_ptr: *const PxTransform,
    triangle_count: u32,
    triangles: *const [f32; 9],
    sweep_hit: *mut PxSweepHit,
    hit_flags: u16,
    cached_index: *const u32,
    inflation: f32,
    double_sided: u8,
) -> u8 {
    if unit_dir_ptr.is_null()
        || triangles.is_null()
        || sweep_hit.is_null()
        || triangle_count == 0
        || !distance.is_finite()
        || distance < 0.0
    {
        return 0;
    }
    let distance = distance.min(1e8);
    let Some(c0) = read_geometry(geom).and_then(Geom::as_convex) else {
        return 0;
    };
    let unit_dir = std::ptr::read_unaligned(unit_dir_ptr);
    let p0 = read_pose(pose_ptr);
    let infl = if inflation.is_finite() {
        inflation.max(0.0)
    } else {
        0.0
    };
    let is_double_sided = double_sided != 0 || (hit_flags & PX_HIT_MESH_BOTH_SIDES) != 0;
    let any_hit = (hit_flags & PX_HIT_MESH_ANY) != 0;

    let Some(b0) = convex_world_bounds(c0, p0, infl) else {
        return 0;
    };
    let mut swept_b = b0;
    let end_disp = v3_scale(unit_dir, distance);
    swept_b.include(v3_add(b0.minimum, end_disp));
    swept_b.include(v3_add(b0.maximum, end_disp));

    let read_tri = |idx: u32| -> [[f32; 3]; 3] {
        let raw = std::ptr::read_unaligned(triangles.add(idx as usize));
        [
            [raw[0], raw[1], raw[2]],
            [raw[3], raw[4], raw[5]],
            [raw[6], raw[7], raw[8]],
        ]
    };

    let mut best_dist = distance;
    let mut best: Option<(f32, [f32; 3], [f32; 3], u16, u32)> = None;
    let mut stop_early = false;
    let mut test_one = |idx: u32| -> bool {
        let tri = read_tri(idx);
        if !swept_b.overlaps(&PxBounds3::from_triangle(tri)) {
            return false;
        }
        let query_max = if best_dist > 0.0 { best_dist } else { 0.0 };
        if let Some((d, n, pos, fl)) = sweep_convex_vs_triangle(
            unit_dir,
            query_max,
            c0,
            p0,
            tri,
            hit_flags,
            infl,
            is_double_sided,
        ) {
            let is_better = match best {
                None => true,
                Some((bd, _, _, _, _)) => d < bd,
            };
            if is_better {
                best_dist = d.max(0.0);
                best = Some((d, n, pos, fl, idx));
                if any_hit {
                    return true;
                }
            }
        }
        false
    };

    let cached = if !cached_index.is_null() {
        let ci = std::ptr::read_unaligned(cached_index);
        if ci < triangle_count {
            if test_one(ci) {
                stop_early = true;
            }
            Some(ci)
        } else {
            None
        }
    } else {
        None
    };

    if !stop_early {
        for idx in 0..triangle_count {
            if cached == Some(idx) {
                continue;
            }
            if test_one(idx) {
                break;
            }
        }
    }
    drop(test_one);

    let Some((dist, normal, pos, flags, face_index)) = best else {
        return 0;
    };
    let mut hit = std::ptr::read_unaligned(sweep_hit);
    hit.face_index = face_index;
    hit.flags = flags | PX_HIT_FACE_INDEX;
    hit.distance = dist;
    hit.normal = normal;
    hit.position = pos;
    std::ptr::write_unaligned(sweep_hit, hit);
    1
}
crate::win64_bridge!(fn mesh_sweep(*const [f32; 3], f32, *const c_void, *const PxTransform, u32, *const [f32; 9], *mut PxSweepHit, u16, *const u32, f32, u8) -> u8);

pub static EXTRA_EXPORTS: &[Export] = &[
    Export {
        name: "?findOverlapTriangleMesh@PxMeshQuery@physx@@SAIAEBVPxGeometry@2@AEBVPxTransform@2@AEBVPxTriangleMeshGeometry@2@1PEAIIIAEA_N@Z",
        ptr: Ptr(mesh_find_overlap_triangle_mesh as *const ()),
    },
    Export {
        name: "?getWorldBounds@PxGeometryQuery@physx@@SA?AVPxBounds3@2@AEBVPxGeometry@2@AEBVPxTransform@2@M@Z",
        ptr: Ptr(crate::bridge_entry!(geom_get_world_bounds)),
    },
    Export {
        name: "?getTriangle@PxMeshQuery@physx@@SAXAEBVPxTriangleMeshGeometry@2@AEBVPxTransform@2@IAEAVPxTriangle@2@PEAI3@Z",
        ptr: Ptr(mesh_get_triangle as *const ()),
    },
    Export {
        name: "?computePenetration@PxGeometryQuery@physx@@SA_NAEAVPxVec3@2@AEAMAEBVPxGeometry@2@AEBVPxTransform@2@23@Z",
        ptr: Ptr(geom_compute_penetration as *const ()),
    },
    Export {
        name: "?PxCreateCollection@@YAPEAVPxCollection@physx@@XZ",
        ptr: Ptr(px_create_collection as *const ()),
    },
    Export {
        name: "?sweep@PxGeometryQuery@physx@@SA_NAEBVPxVec3@2@MAEBVPxGeometry@2@AEBVPxTransform@2@12AEAUPxSweepHit@2@V?$PxFlags@W4Enum@PxHitFlag@physx@@G@2@M@Z",
        ptr: Ptr(crate::bridge_entry!(geom_sweep)),
    },
    Export {
        name: "?sweep@PxMeshQuery@physx@@SA_NAEBVPxVec3@2@MAEBVPxGeometry@2@AEBVPxTransform@2@IPEBVPxTriangle@2@AEAUPxSweepHit@2@V?$PxFlags@W4Enum@PxHitFlag@physx@@G@2@PEBIM_N@Z",
        ptr: Ptr(crate::bridge_entry!(mesh_sweep)),
    },
    Export {
        name: "?raycast@PxGeometryQuery@physx@@SAIAEBVPxVec3@2@0AEBVPxGeometry@2@AEBVPxTransform@2@MV?$PxFlags@W4Enum@PxHitFlag@physx@@G@2@IPEIAUPxRaycastHit@2@@Z",
        ptr: Ptr(crate::bridge_entry!(geom_raycast)),
    },
    Export {
        name: "?pointDistance@PxGeometryQuery@physx@@SAMAEBVPxVec3@2@AEBVPxGeometry@2@AEBVPxTransform@2@PEAV32@@Z",
        ptr: Ptr(crate::bridge_entry!(geom_point_distance)),
    },
    Export {
        name: "?overlap@PxGeometryQuery@physx@@SA_NAEBVPxGeometry@2@AEBVPxTransform@2@01@Z",
        ptr: Ptr(geom_overlap as *const ()),
    },
    Export {
        name: "?PxTransformFromSegment@physx@@YA?AVPxTransform@1@AEBVPxVec3@1@0PEAM@Z",
        ptr: Ptr(px_transform_from_segment as *const ()),
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn id_pose(p: [f32; 3]) -> PxTransform {
        PxTransform {
            q: [0.0, 0.0, 0.0, 1.0],
            p,
        }
    }

    fn rot_z_pose(p: [f32; 3], angle_rad: f32) -> PxTransform {
        let half = angle_rad * 0.5;
        PxTransform {
            q: [0.0, 0.0, half.sin(), half.cos()],
            p,
        }
    }

    #[test]
    fn px_collection_and_geometry_queries() {
        assert_eq!(EXTRA_EXPORTS.len(), 11);
        unsafe {
            let col = px_create_collection();
            assert!(!col.is_null());
            assert_eq!(collection_get_nb_objects(col), 0);

            let dummy_obj = 0x1234_5678usize as *mut c_void;
            collection_add_object(col, dummy_obj, 42);
            assert_eq!(collection_get_nb_objects(col), 1);
            assert_eq!(collection_get_object(col, 0), dummy_obj);
            assert_eq!(collection_find(col, 42), dummy_obj);
            assert_eq!(collection_get_id(col, dummy_obj), 42);

            collection_release(col);
        }
    }

    #[test]
    fn world_bounds_for_analytic_geometries() {
        unsafe {
            let mut b = PxBounds3::empty();

            // Sphere at (1, 2, 3), r = 2, inflation = 1.0
            let sphere = PxSphereGeometry {
                geom_type: PX_GEOM_SPHERE,
                radius: 2.0,
            };
            let sp = id_pose([1.0, 2.0, 3.0]);
            geom_get_world_bounds(&mut b, &sphere as *const _ as *const c_void, &sp, 1.0);
            assert!((b.minimum[0] - (-1.0)).abs() < 1e-5);
            assert!((b.maximum[2] - 5.0).abs() < 1e-5);

            // Box rotated 90 deg around Z: extents (1, 3, 2) become (3, 1, 2).
            let bx = PxBoxGeometry {
                geom_type: PX_GEOM_BOX,
                half_extents: [1.0, 3.0, 2.0],
            };
            let bp = rot_z_pose([10.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2);
            geom_get_world_bounds(&mut b, &bx as *const _ as *const c_void, &bp, 1.0);
            assert!((b.minimum[0] - 7.0).abs() < 1e-4);
            assert!((b.maximum[0] - 13.0).abs() < 1e-4);
            assert!((b.minimum[1] - (-1.0)).abs() < 1e-4);
            assert!((b.maximum[1] - 1.0).abs() < 1e-4);

            // Capsule rotated 90 deg around Z (local X -> world Y): halfHeight=2, radius=0.5
            let cap = PxCapsuleGeometry {
                geom_type: PX_GEOM_CAPSULE,
                radius: 0.5,
                half_height: 2.0,
            };
            let cp = rot_z_pose([0.0, 5.0, 0.0], std::f32::consts::FRAC_PI_2);
            geom_get_world_bounds(&mut b, &cap as *const _ as *const c_void, &cp, 1.0);
            assert!((b.minimum[0] - (-0.5)).abs() < 1e-4);
            assert!((b.maximum[1] - 7.5).abs() < 1e-4);
            assert!((b.minimum[1] - 2.5).abs() < 1e-4);

            // Plane with normal +Y at y = 3 -> maximum.y == 3.
            let pl = PxPlaneGeometry {
                geom_type: PX_GEOM_PLANE,
            };
            let pp = rot_z_pose([0.0, 3.0, 0.0], std::f32::consts::FRAC_PI_2);
            geom_get_world_bounds(&mut b, &pl as *const _ as *const c_void, &pp, 1.0);
            assert!((b.maximum[1] - 3.0).abs() < 1e-4);

            // Null triangle mesh pointer returns empty bounds.
            let empty_tri = PxTriangleMeshGeometry {
                geom_type: PX_GEOM_TRIANGLE_MESH,
                scale: PxMeshScale {
                    scale: [1.0, 1.0, 1.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                },
                mesh_flags: 0,
                _pad: [0; 7],
                triangle_mesh: std::ptr::null(),
            };
            geom_get_world_bounds(&mut b, &empty_tri as *const _ as *const c_void, &sp, 1.0);
            assert!(b.minimum[0] > b.maximum[0]);
        }
    }

    #[test]
    fn point_distance_for_analytic_geometries() {
        unsafe {
            let mut closest = [0.0f32; 3];

            // Sphere at origin, r = 2; point at (5, 0, 0) -> dist = 3, sq = 9, closest = (2, 0, 0).
            let sphere = PxSphereGeometry {
                geom_type: PX_GEOM_SPHERE,
                radius: 2.0,
            };
            let p0 = id_pose([0.0, 0.0, 0.0]);
            let d2 = geom_point_distance(
                &[5.0, 0.0, 0.0],
                &sphere as *const _ as *const c_void,
                &p0,
                &mut closest,
            );
            assert!((d2 - 9.0).abs() < 1e-4);
            assert!((closest[0] - 2.0).abs() < 1e-4);
            assert_eq!(
                geom_point_distance(
                    &[1.0, 0.0, 0.0],
                    &sphere as *const _ as *const c_void,
                    &p0,
                    std::ptr::null_mut()
                ),
                0.0
            );

            // Box [-1, 1]^3 at origin; point at (4, 5, 0) -> closest (1, 1, 0), sq = 9 + 16 = 25.
            let bx = PxBoxGeometry {
                geom_type: PX_GEOM_BOX,
                half_extents: [1.0, 1.0, 1.0],
            };
            let d2 = geom_point_distance(
                &[4.0, 5.0, 0.0],
                &bx as *const _ as *const c_void,
                &p0,
                &mut closest,
            );
            assert!((d2 - 25.0).abs() < 1e-4);
            assert!((closest[0] - 1.0).abs() < 1e-4 && (closest[1] - 1.0).abs() < 1e-4);

            // Capsule along X [-2, 2], r = 1; point at (0, 4, 0) -> dist = 3, sq = 9.
            let cap = PxCapsuleGeometry {
                geom_type: PX_GEOM_CAPSULE,
                radius: 1.0,
                half_height: 2.0,
            };
            let d2 = geom_point_distance(
                &[0.0, 4.0, 0.0],
                &cap as *const _ as *const c_void,
                &p0,
                &mut closest,
            );
            assert!((d2 - 9.0).abs() < 1e-4);
            assert!((closest[1] - 1.0).abs() < 1e-4);

            // Null convex mesh pointer returns -1.0.
            let empty_cm = PxConvexMeshGeometry {
                geom_type: PX_GEOM_CONVEX_MESH,
                scale: PxMeshScale {
                    scale: [1.0, 1.0, 1.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                },
                convex_mesh: std::ptr::null(),
                mesh_flags: 0,
                _pad: [0; 7],
            };
            assert_eq!(
                geom_point_distance(
                    &[0.0, 0.0, 0.0],
                    &empty_cm as *const _ as *const c_void,
                    &p0,
                    std::ptr::null_mut()
                ),
                -1.0
            );
        }
    }

    #[test]
    fn raycast_sphere_box_capsule_plane() {
        unsafe {
            let flags = PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE;
            let mut hit: PxRaycastHit = std::mem::zeroed();

            // Sphere at (5, 0, 0), r = 1; ray from origin along +X -> hit at x=4, dist=4, normal=(-1,0,0).
            let sphere = PxSphereGeometry {
                geom_type: PX_GEOM_SPHERE,
                radius: 1.0,
            };
            let sp = id_pose([5.0, 0.0, 0.0]);
            assert_eq!(
                geom_raycast(
                    &[0.0, 0.0, 0.0],
                    &[1.0, 0.0, 0.0],
                    &sphere as *const _ as *const c_void,
                    &sp,
                    10.0,
                    flags,
                    1,
                    &mut hit
                ),
                1
            );
            assert!((hit.distance - 4.0).abs() < 1e-4);
            assert!((hit.position[0] - 4.0).abs() < 1e-4);
            assert!((hit.normal[0] - (-1.0)).abs() < 1e-4);

            // Box at (6, 0, 0), he=(1,2,2) -> hit at x=5, dist=5, normal=(-1,0,0).
            let bx = PxBoxGeometry {
                geom_type: PX_GEOM_BOX,
                half_extents: [1.0, 2.0, 2.0],
            };
            let bp = id_pose([6.0, 0.0, 0.0]);
            assert_eq!(
                geom_raycast(
                    &[0.0, 0.5, 0.0],
                    &[1.0, 0.0, 0.0],
                    &bx as *const _ as *const c_void,
                    &bp,
                    10.0,
                    flags,
                    1,
                    &mut hit
                ),
                1
            );
            assert!((hit.distance - 5.0).abs() < 1e-4);
            assert!((hit.normal[0] - (-1.0)).abs() < 1e-4);

            // Capsule standing vertically along Y at (4, 0, 0), r=0.5, hh=2 -> hit at x=3.5, dist=3.5.
            let cap = PxCapsuleGeometry {
                geom_type: PX_GEOM_CAPSULE,
                radius: 0.5,
                half_height: 2.0,
            };
            let cp = rot_z_pose([4.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2);
            assert_eq!(
                geom_raycast(
                    &[0.0, 1.0, 0.0],
                    &[1.0, 0.0, 0.0],
                    &cap as *const _ as *const c_void,
                    &cp,
                    10.0,
                    flags,
                    1,
                    &mut hit
                ),
                1
            );
            assert!((hit.distance - 3.5).abs() < 1e-4);
            assert!((hit.normal[0] - (-1.0)).abs() < 1e-4);

            // Ground plane y = 0 (normal +Y); ray from (0, 5, 0) downwards (0, -1, 0) -> dist = 5.
            let pl = PxPlaneGeometry {
                geom_type: PX_GEOM_PLANE,
            };
            let pp = rot_z_pose([0.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2);
            assert_eq!(
                geom_raycast(
                    &[0.0, 5.0, 0.0],
                    &[0.0, -1.0, 0.0],
                    &pl as *const _ as *const c_void,
                    &pp,
                    10.0,
                    flags,
                    1,
                    &mut hit
                ),
                1
            );
            assert!((hit.distance - 5.0).abs() < 1e-4);
            assert!((hit.normal[1] - 1.0).abs() < 1e-4);
            // Ray shooting away from plane misses.
            assert_eq!(
                geom_raycast(
                    &[0.0, 5.0, 0.0],
                    &[0.0, 1.0, 0.0],
                    &pl as *const _ as *const c_void,
                    &pp,
                    10.0,
                    flags,
                    1,
                    &mut hit
                ),
                0
            );
        }
    }

    #[test]
    fn overlap_and_penetration_resolve_contacts() {
        unsafe {
            let sphere = PxSphereGeometry {
                geom_type: PX_GEOM_SPHERE,
                radius: 1.0,
            };
            let bx = PxBoxGeometry {
                geom_type: PX_GEOM_BOX,
                half_extents: [1.0, 1.0, 1.0],
            };
            let cap = PxCapsuleGeometry {
                geom_type: PX_GEOM_CAPSULE,
                radius: 0.5,
                half_height: 1.0,
            };
            let pl = PxPlaneGeometry {
                geom_type: PX_GEOM_PLANE,
            };

            let check_pair = |g0: *const c_void,
                              p0: PxTransform,
                              g1: *const c_void,
                              p1: PxTransform,
                              expected_depth: f32| {
                assert_eq!(geom_overlap(g0, &p0, g1, &p1), 1);
                let mut dir = [0.0f32; 3];
                let mut depth = 0.0f32;
                assert_eq!(geom_compute_penetration(&mut dir, &mut depth, g0, &p0, g1, &p1), 1);
                assert!(
                    (depth - expected_depth).abs() < 1e-3,
                    "depth {depth} != expected {expected_depth}"
                );
                assert!((v3_len(dir) - 1.0).abs() < 1e-4);
                // Shifting pose0 along dir * (depth + eps) must resolve the overlap!
                let mut separated = p0;
                separated.p = v3_add(p0.p, v3_scale(dir, depth + 1e-3));
                assert_eq!(geom_overlap(g0, &separated, g1, &p1), 0);
            };

            // Sphere vs Sphere (centers 1.5 apart, r=1+1 -> depth 0.5)
            check_pair(
                &sphere as *const _ as *const c_void,
                id_pose([1.5, 0.0, 0.0]),
                &sphere as *const _ as *const c_void,
                id_pose([0.0, 0.0, 0.0]),
                0.5,
            );
            // Sphere vs Box (sphere at x=1.7, r=1; box [-1,1]^3 -> depth 0.3)
            check_pair(
                &sphere as *const _ as *const c_void,
                id_pose([1.7, 0.0, 0.0]),
                &bx as *const _ as *const c_void,
                id_pose([0.0, 0.0, 0.0]),
                0.3,
            );
            // Box vs Box (centers 1.6 apart along X, he=1+1 -> depth 0.4)
            check_pair(
                &bx as *const _ as *const c_void,
                id_pose([1.6, 0.0, 0.0]),
                &bx as *const _ as *const c_void,
                id_pose([0.0, 0.0, 0.0]),
                0.4,
            );
            // Capsule vs Box (capsule along X at y=1.2, r=0.5; box top at y=1.0 -> depth 0.3)
            check_pair(
                &cap as *const _ as *const c_void,
                id_pose([0.0, 1.2, 0.0]),
                &bx as *const _ as *const c_void,
                id_pose([0.0, 0.0, 0.0]),
                0.3,
            );
            // Capsule vs Plane (plane y <= 0, capsule horizontal at y=0.25, r=0.5 -> depth 0.25)
            check_pair(
                &cap as *const _ as *const c_void,
                id_pose([0.0, 0.25, 0.0]),
                &pl as *const _ as *const c_void,
                rot_z_pose([0.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2),
                0.25,
            );

            // Disjoint shapes return 0.
            let far = id_pose([10.0, 0.0, 0.0]);
            let orig = id_pose([0.0, 0.0, 0.0]);
            assert_eq!(
                geom_overlap(
                    &bx as *const _ as *const c_void,
                    &far,
                    &bx as *const _ as *const c_void,
                    &orig
                ),
                0
            );
        }
    }

    #[test]
    fn sweep_analytic_geometries_and_mtd() {
        unsafe {
            let sphere = PxSphereGeometry {
                geom_type: PX_GEOM_SPHERE,
                radius: 1.0,
            };
            let bx = PxBoxGeometry {
                geom_type: PX_GEOM_BOX,
                half_extents: [1.0, 1.0, 1.0],
            };
            let pl = PxPlaneGeometry {
                geom_type: PX_GEOM_PLANE,
            };
            let flags = PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE;
            let mut hit: PxSweepHit = std::mem::zeroed();

            // Sweep sphere from (-5, 0, 0) along +X into box at (0, 0, 0) -> gap is 3.0.
            let p0 = id_pose([-5.0, 0.0, 0.0]);
            let p1 = id_pose([0.0, 0.0, 0.0]);
            assert_eq!(
                geom_sweep(
                    &[1.0, 0.0, 0.0],
                    10.0,
                    &sphere as *const _ as *const c_void,
                    &p0,
                    &bx as *const _ as *const c_void,
                    &p1,
                    &mut hit,
                    flags,
                    0.0
                ),
                1
            );
            assert!((hit.distance - 3.0).abs() < 1e-3, "got dist {}", hit.distance);
            assert!((hit.normal[0] - (-1.0)).abs() < 1e-3);

            // Sweep box from (-5, 0, 0) along +X into box at (0, 0, 0) -> gap is 3.0.
            assert_eq!(
                geom_sweep(
                    &[1.0, 0.0, 0.0],
                    10.0,
                    &bx as *const _ as *const c_void,
                    &p0,
                    &bx as *const _ as *const c_void,
                    &p1,
                    &mut hit,
                    flags,
                    0.0
                ),
                1
            );
            assert!((hit.distance - 3.0).abs() < 1e-3, "got dist {}", hit.distance);
            assert!((hit.normal[0] - (-1.0)).abs() < 1e-3);

            // Sweep box downwards onto ground plane y=0 from y=4 (he=1) -> dist = 3.0.
            let p_above = id_pose([0.0, 4.0, 0.0]);
            let p_ground = rot_z_pose([0.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2);
            assert_eq!(
                geom_sweep(
                    &[0.0, -1.0, 0.0],
                    10.0,
                    &bx as *const _ as *const c_void,
                    &p_above,
                    &pl as *const _ as *const c_void,
                    &p_ground,
                    &mut hit,
                    flags,
                    0.0
                ),
                1
            );
            assert!((hit.distance - 3.0).abs() < 1e-3);
            assert!((hit.normal[1] - 1.0).abs() < 1e-3);

            // Initial overlap with eMTD returns negative penetration depth.
            let p_overlap = id_pose([1.5, 0.0, 0.0]);
            assert_eq!(
                geom_sweep(
                    &[-1.0, 0.0, 0.0],
                    5.0,
                    &sphere as *const _ as *const c_void,
                    &p_overlap,
                    &sphere as *const _ as *const c_void,
                    &p1,
                    &mut hit,
                    flags | PX_HIT_MTD,
                    0.0
                ),
                1
            );
            assert!((hit.distance - (-0.5)).abs() < 1e-3);
            assert!((hit.normal[0] - 1.0).abs() < 1e-3);
        }
    }

    fn id_scale() -> PxMeshScale {
        PxMeshScale {
            scale: [1.0, 1.0, 1.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// Builds an exact `Gu::ConvexMesh` (`0xa8` bytes) + `Gu::ConvexHullData` buffer for cube `[-1, 1]^3`.
    struct TestConvexCube {
        obj: [u8; 0xa8],
        _hull: Vec<u8>,
    }

    impl TestConvexCube {
        fn new() -> Self {
            let nb_verts: usize = 8;
            let nb_polys: usize = 6;
            let nb_edges: i16 = 12;
            let edges_abs = nb_edges as usize;
            let index_off = nb_verts * 15 + (edges_abs + nb_polys * 10) * 2;
            let index_len: usize = 24; // 6 quads * 4 verts
            let mut hull = vec![0u8; index_off + index_len];

            // 6 polygon planes + index_base + nb_verts at [0 .. nb_polys * 20)
            let polys: [([f32; 4], [u8; 4]); 6] = [
                ([1.0, 0.0, 0.0, -1.0], [1, 3, 7, 5]),  // +X
                ([-1.0, 0.0, 0.0, -1.0], [0, 4, 6, 2]), // -X
                ([0.0, 1.0, 0.0, -1.0], [2, 6, 7, 3]),  // +Y
                ([0.0, -1.0, 0.0, -1.0], [0, 1, 5, 4]), // -Y
                ([0.0, 0.0, 1.0, -1.0], [4, 5, 7, 6]),  // +Z
                ([0.0, 0.0, -1.0, -1.0], [0, 2, 3, 1]), // -Z
            ];
            for (i, (plane, idxs)) in polys.iter().enumerate() {
                let p = i * 20;
                unsafe {
                    std::ptr::write_unaligned(hull.as_mut_ptr().add(p) as *mut [f32; 4], *plane);
                    std::ptr::write_unaligned(
                        hull.as_mut_ptr().add(p + 0x10) as *mut u16,
                        (i * 4) as u16,
                    );
                    hull[p + 0x12] = 4;
                    for (k, &vi) in idxs.iter().enumerate() {
                        hull[index_off + i * 4 + k] = vi;
                    }
                }
            }

            // 8 cube vertices at [nb_polys * 20 ..)
            let verts: [[f32; 3]; 8] = [
                [-1.0, -1.0, -1.0],
                [1.0, -1.0, -1.0],
                [-1.0, 1.0, -1.0],
                [1.0, 1.0, -1.0],
                [-1.0, -1.0, 1.0],
                [1.0, -1.0, 1.0],
                [-1.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
            ];
            let v_off = nb_polys * 20;
            for (i, v) in verts.iter().enumerate() {
                unsafe {
                    std::ptr::write_unaligned(
                        hull.as_mut_ptr().add(v_off + i * 12) as *mut [f32; 3],
                        *v,
                    );
                }
            }

            let mut obj = [0u8; 0xa8];
            unsafe {
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x08) as *mut u16, 2u16);
                std::ptr::write_unaligned(
                    obj.as_mut_ptr().add(0x20) as *mut [f32; 3],
                    [0.0, 0.0, 0.0],
                );
                std::ptr::write_unaligned(
                    obj.as_mut_ptr().add(0x2c) as *mut [f32; 3],
                    [1.0, 1.0, 1.0],
                );
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x44) as *mut i16, nb_edges);
                obj[0x46] = nb_verts as u8;
                obj[0x47] = nb_polys as u8;
                std::ptr::write_unaligned(
                    obj.as_mut_ptr().add(0x48) as *mut *const u8,
                    hull.as_ptr(),
                );
                std::ptr::write_unaligned(
                    obj.as_mut_ptr().add(0x68) as *mut u32,
                    index_len as u32,
                );
            }
            Self { obj, _hull: hull }
        }

        fn geom(&self, scale: PxMeshScale) -> PxConvexMeshGeometry {
            PxConvexMeshGeometry {
                geom_type: PX_GEOM_CONVEX_MESH,
                scale,
                convex_mesh: self.obj.as_ptr(),
                mesh_flags: 0,
                _pad: [0; 7],
            }
        }
    }

    /// Builds an exact `Gu::BV4TriangleMesh` (`0x118` bytes) with 16-bit or 32-bit indices.
    struct TestTriMesh {
        obj: [u8; 0x118],
        _verts: Vec<[f32; 3]>,
        _idx16: Vec<u16>,
        _idx32: Vec<u32>,
        _adj: Vec<u32>,
    }

    impl TestTriMesh {
        fn new(
            verts: Vec<[f32; 3]>,
            tris: &[[u32; 3]],
            use_16bit: bool,
            adj: Option<Vec<u32>>,
        ) -> Self {
            let mut min_p = [f32::MAX; 3];
            let mut max_p = [-f32::MAX; 3];
            for v in &verts {
                for k in 0..3 {
                    min_p[k] = min_p[k].min(v[k]);
                    max_p[k] = max_p[k].max(v[k]);
                }
            }
            let center = [
                (min_p[0] + max_p[0]) * 0.5,
                (min_p[1] + max_p[1]) * 0.5,
                (min_p[2] + max_p[2]) * 0.5,
            ];
            let extents = [
                (max_p[0] - min_p[0]) * 0.5,
                (max_p[1] - min_p[1]) * 0.5,
                (max_p[2] - min_p[2]) * 0.5,
            ];

            let mut idx16 = Vec::new();
            let mut idx32 = Vec::new();
            let tri_ptr: *const u8 = if use_16bit {
                for t in tris {
                    idx16.push(t[0] as u16);
                    idx16.push(t[1] as u16);
                    idx16.push(t[2] as u16);
                }
                idx16.as_ptr() as *const u8
            } else {
                for t in tris {
                    idx32.push(t[0]);
                    idx32.push(t[1]);
                    idx32.push(t[2]);
                }
                idx32.as_ptr() as *const u8
            };
            let adj_vec = adj.unwrap_or_default();
            let adj_ptr = if adj_vec.is_empty() {
                std::ptr::null()
            } else {
                adj_vec.as_ptr()
            };

            let mut obj = [0u8; 0x118];
            let mut flags = if use_16bit {
                PX_TRIMESH_16_BIT_INDICES
            } else {
                0
            };
            if !adj_vec.is_empty() {
                flags |= PX_TRIMESH_ADJACENCY_INFO;
            }
            unsafe {
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x08) as *mut u16, 4u16);
                std::ptr::write_unaligned(
                    obj.as_mut_ptr().add(0x20) as *mut u32,
                    verts.len() as u32,
                );
                std::ptr::write_unaligned(
                    obj.as_mut_ptr().add(0x24) as *mut u32,
                    tris.len() as u32,
                );
                std::ptr::write_unaligned(
                    obj.as_mut_ptr().add(0x28) as *mut *const [f32; 3],
                    verts.as_ptr(),
                );
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x30) as *mut *const u8, tri_ptr);
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x38) as *mut [f32; 3], center);
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x44) as *mut [f32; 3], extents);
                obj[0x5c] = flags;
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x70) as *mut *const u32, adj_ptr);
            }

            Self {
                obj,
                _verts: verts,
                _idx16: idx16,
                _idx32: idx32,
                _adj: adj_vec,
            }
        }

        fn geom(&self, scale: PxMeshScale, mesh_flags: u8) -> PxTriangleMeshGeometry {
            PxTriangleMeshGeometry {
                geom_type: PX_GEOM_TRIANGLE_MESH,
                scale,
                mesh_flags,
                _pad: [0; 7],
                triangle_mesh: self.obj.as_ptr(),
            }
        }
    }

    /// Builds an exact `Gu::HeightField` (`0x88` bytes) + sample grid.
    struct TestHeightField {
        obj: [u8; 0x88],
        _samples: Vec<PxHeightFieldSample>,
    }

    impl TestHeightField {
        fn new(rows: u32, cols: u32, samples: Vec<PxHeightFieldSample>, thickness: f32) -> Self {
            assert_eq!(samples.len(), (rows * cols) as usize);
            let mut obj = [0u8; 0x88];
            unsafe {
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x08) as *mut u16, 1u16);
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x38) as *mut u32, rows);
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x3c) as *mut u32, cols);
                std::ptr::write_unaligned(
                    obj.as_mut_ptr().add(0x50) as *mut *const PxHeightFieldSample,
                    samples.as_ptr(),
                );
                std::ptr::write_unaligned(obj.as_mut_ptr().add(0x58) as *mut f32, thickness);
            }
            Self {
                obj,
                _samples: samples,
            }
        }

        fn geom(
            &self,
            height_scale: f32,
            row_scale: f32,
            column_scale: f32,
            flags: u8,
        ) -> PxHeightFieldGeometry {
            PxHeightFieldGeometry {
                geom_type: PX_GEOM_HEIGHTFIELD,
                _pad0: 0,
                height_field: self.obj.as_ptr(),
                height_scale,
                row_scale,
                column_scale,
                height_field_flags: flags,
                _pad1: [0; 3],
            }
        }
    }

    #[test]
    fn cooked_convex_mesh_queries() {
        unsafe {
            let cube = TestConvexCube::new();
            let scaled = PxMeshScale {
                scale: [2.0, 1.0, 3.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
            };
            let cm = cube.geom(scaled);
            let pose = id_pose([10.0, 0.0, 0.0]);

            // 1. World bounds with inflation = 1.5 -> extents (2,1,3)*1.5 = (3, 1.5, 4.5).
            let mut b = PxBounds3::empty();
            geom_get_world_bounds(&mut b, &cm as *const _ as *const c_void, &pose, 1.5);
            assert!((b.minimum[0] - 7.0).abs() < 1e-4);
            assert!((b.maximum[0] - 13.0).abs() < 1e-4);
            assert!((b.minimum[1] - (-1.5)).abs() < 1e-4);
            assert!((b.maximum[2] - 4.5).abs() < 1e-4);

            // 2. Point distance: outside +X face, outside corner, and inside.
            let mut cp = [0.0f32; 3];
            let d2 = geom_point_distance(
                &[15.0, 0.0, 0.0],
                &cm as *const _ as *const c_void,
                &pose,
                &mut cp,
            );
            assert!((d2 - 9.0).abs() < 1e-4, "got d2={d2}");
            assert!((cp[0] - 12.0).abs() < 1e-4);
            assert_eq!(
                geom_point_distance(
                    &[10.5, 0.2, -1.0],
                    &cm as *const _ as *const c_void,
                    &pose,
                    std::ptr::null_mut(),
                ),
                0.0
            );

            // 3. Raycast: external hit + internal hit + negative-scale mirror.
            let flags = PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE;
            let mut rhit: PxRaycastHit = std::mem::zeroed();
            assert_eq!(
                geom_raycast(
                    &[0.0, 0.0, 0.0],
                    &[1.0, 0.0, 0.0],
                    &cm as *const _ as *const c_void,
                    &pose,
                    20.0,
                    flags,
                    1,
                    &mut rhit,
                ),
                1
            );
            assert!((rhit.distance - 8.0).abs() < 1e-4, "dist={}", rhit.distance);
            assert!((rhit.position[0] - 8.0).abs() < 1e-4);
            assert!((rhit.normal[0] - (-1.0)).abs() < 1e-4);
            assert_eq!(rhit.face_index, 1); // -X face

            // Ray starting inside returns distance 0 and normal = -dir.
            assert_eq!(
                geom_raycast(
                    &[10.0, 0.0, 0.0],
                    &[1.0, 0.0, 0.0],
                    &cm as *const _ as *const c_void,
                    &pose,
                    20.0,
                    flags,
                    1,
                    &mut rhit,
                ),
                1
            );
            assert_eq!(rhit.distance, 0.0);
            assert!((rhit.normal[0] - (-1.0)).abs() < 1e-4);

            // Mirrored scale (-2, 1, 1) still hits at x = 8 with outward normal (-1, 0, 0).
            let cm_mirror = cube.geom(PxMeshScale {
                scale: [-2.0, 1.0, 1.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
            });
            assert_eq!(
                geom_raycast(
                    &[0.0, 0.0, 0.0],
                    &[1.0, 0.0, 0.0],
                    &cm_mirror as *const _ as *const c_void,
                    &pose,
                    20.0,
                    flags,
                    1,
                    &mut rhit,
                ),
                1
            );
            assert!((rhit.distance - 8.0).abs() < 1e-4);
            assert!((rhit.normal[0] - (-1.0)).abs() < 1e-4);

            // 4. Overlap & Penetration (Sphere outside, Sphere center inside, Box, Capsule, Convex, Plane).
            let cm_unit = cube.geom(id_scale());
            let sphere = PxSphereGeometry {
                geom_type: PX_GEOM_SPHERE,
                radius: 1.0,
            };
            let bx = PxBoxGeometry {
                geom_type: PX_GEOM_BOX,
                half_extents: [1.0, 1.0, 1.0],
            };
            let cap = PxCapsuleGeometry {
                geom_type: PX_GEOM_CAPSULE,
                radius: 0.5,
                half_height: 1.0,
            };
            let pl = PxPlaneGeometry {
                geom_type: PX_GEOM_PLANE,
            };
            let orig = id_pose([0.0, 0.0, 0.0]);

            let check_mtd = |g0: *const c_void,
                             p0: PxTransform,
                             g1: *const c_void,
                             p1: PxTransform,
                             expected_depth: f32| {
                assert_eq!(geom_overlap(g0, &p0, g1, &p1), 1);
                let mut dir = [0.0f32; 3];
                let mut depth = 0.0f32;
                assert_eq!(
                    geom_compute_penetration(&mut dir, &mut depth, g0, &p0, g1, &p1),
                    1
                );
                assert!(
                    (depth - expected_depth).abs() < 1e-2,
                    "depth {depth} != expected {expected_depth}"
                );
                assert!((v3_len(dir) - 1.0).abs() < 1e-3);
                let mut sep = p0;
                sep.p = v3_add(p0.p, v3_scale(dir, depth + 2e-3));
                assert_eq!(geom_overlap(g0, &sep, g1, &p1), 0);
            };

            // Sphere at (1.7, 0, 0) vs unit ConvexMesh [-1,1]^3 -> depth 0.3
            check_mtd(
                &sphere as *const _ as *const c_void,
                id_pose([1.7, 0.0, 0.0]),
                &cm_unit as *const _ as *const c_void,
                orig,
                0.3,
            );
            // Sphere center INSIDE ConvexMesh at (0.6, 0, 0), r=1 -> depth 1.4
            check_mtd(
                &sphere as *const _ as *const c_void,
                id_pose([0.6, 0.0, 0.0]),
                &cm_unit as *const _ as *const c_void,
                orig,
                1.4,
            );
            // Box vs ConvexMesh (centers 1.6 apart along X -> depth 0.4)
            check_mtd(
                &bx as *const _ as *const c_void,
                id_pose([1.6, 0.0, 0.0]),
                &cm_unit as *const _ as *const c_void,
                orig,
                0.4,
            );
            // Capsule vs ConvexMesh (y=1.2, r=0.5, cube top y=1.0 -> depth 0.3)
            check_mtd(
                &cap as *const _ as *const c_void,
                id_pose([0.0, 1.2, 0.0]),
                &cm_unit as *const _ as *const c_void,
                orig,
                0.3,
            );
            // ConvexMesh vs ConvexMesh (centers 1.5 apart -> depth 0.5)
            check_mtd(
                &cm_unit as *const _ as *const c_void,
                id_pose([1.5, 0.0, 0.0]),
                &cm_unit as *const _ as *const c_void,
                orig,
                0.5,
            );
            // ConvexMesh vs Plane (ground y=0, cube centered at y=0.6 -> depth 0.4)
            check_mtd(
                &cm_unit as *const _ as *const c_void,
                id_pose([0.0, 0.6, 0.0]),
                &pl as *const _ as *const c_void,
                rot_z_pose([0.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2),
                0.4,
            );

            // 5. Sweeps involving ConvexMesh (both as swept geom0 and static geom1).
            let mut shit: PxSweepHit = std::mem::zeroed();
            let p_left = id_pose([-5.0, 0.0, 0.0]);
            assert_eq!(
                geom_sweep(
                    &[1.0, 0.0, 0.0],
                    10.0,
                    &sphere as *const _ as *const c_void,
                    &p_left,
                    &cm_unit as *const _ as *const c_void,
                    &orig,
                    &mut shit,
                    flags,
                    0.0,
                ),
                1
            );
            assert!((shit.distance - 3.0).abs() < 1e-2, "dist={}", shit.distance);
            assert!((shit.normal[0] - (-1.0)).abs() < 1e-2);

            assert_eq!(
                geom_sweep(
                    &[1.0, 0.0, 0.0],
                    10.0,
                    &cm_unit as *const _ as *const c_void,
                    &p_left,
                    &cm_unit as *const _ as *const c_void,
                    &orig,
                    &mut shit,
                    flags,
                    0.0,
                ),
                1
            );
            assert!((shit.distance - 3.0).abs() < 1e-2, "dist={}", shit.distance);

            // ConvexMesh swept onto Plane y=0 from y=4 -> dist = 3.0
            let p_above = id_pose([0.0, 4.0, 0.0]);
            let p_ground = rot_z_pose([0.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2);
            assert_eq!(
                geom_sweep(
                    &[0.0, -1.0, 0.0],
                    10.0,
                    &cm_unit as *const _ as *const c_void,
                    &p_above,
                    &pl as *const _ as *const c_void,
                    &p_ground,
                    &mut shit,
                    flags,
                    0.0,
                ),
                1
            );
            assert!((shit.distance - 3.0).abs() < 1e-3);
            assert!((shit.normal[1] - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn cooked_triangle_mesh_16bit_and_32bit_queries() {
        unsafe {
            // Two-triangle horizontal quad in XZ at y=0 (normal +Y), covering [-2, 2] x [-2, 2],
            // plus a second elevated quad at y=2 for multi-hit raycast testing.
            let verts = vec![
                [-2.0, 0.0, -2.0], // 0
                [-2.0, 0.0, 2.0],  // 1
                [2.0, 0.0, -2.0],  // 2
                [2.0, 0.0, 2.0],   // 3
                [-2.0, 2.0, -2.0], // 4
                [-2.0, 2.0, 2.0],  // 5
                [2.0, 2.0, -2.0],  // 6
                [2.0, 2.0, 2.0],   // 7
            ];
            // Winding (0,1,2): (0,0,4) x (4,0,0) = (0, +16, 0) -> normal +Y!
            let tris = [[0, 1, 2], [2, 1, 3], [4, 5, 6], [6, 5, 7]];

            for use_16bit in [true, false] {
                let tm = TestTriMesh::new(verts.clone(), &tris, use_16bit, None);
                let geom = tm.geom(id_scale(), PX_MESH_GEOM_TIGHT_BOUNDS);
                let orig = id_pose([0.0, 0.0, 0.0]);

                // 1. World bounds
                let mut b = PxBounds3::empty();
                geom_get_world_bounds(&mut b, &geom as *const _ as *const c_void, &orig, 1.0);
                assert!((b.minimum[0] - (-2.0)).abs() < 1e-4);
                assert!((b.maximum[1] - 2.0).abs() < 1e-4);
                assert!((b.maximum[2] - 2.0).abs() < 1e-4);

                // 2. Point distance
                let mut cp = [0.0f32; 3];
                let d2 = geom_point_distance(
                    &[0.5, 5.0, 0.5],
                    &geom as *const _ as *const c_void,
                    &orig,
                    &mut cp,
                );
                assert!((d2 - 9.0).abs() < 1e-4);
                assert!((cp[1] - 2.0).abs() < 1e-4);

                // 3. Raycast downward: single closest hit (hits y=2 quad at dist=3)
                let flags = PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE | PX_HIT_UV;
                let mut hits: [PxRaycastHit; 4] = std::mem::zeroed();
                assert_eq!(
                    geom_raycast(
                        &[-0.5, 5.0, -0.5],
                        &[0.0, -1.0, 0.0],
                        &geom as *const _ as *const c_void,
                        &orig,
                        10.0,
                        flags,
                        4,
                        hits.as_mut_ptr(),
                    ),
                    1
                );
                assert!((hits[0].distance - 3.0).abs() < 1e-4);
                assert_eq!(hits[0].face_index, 2);
                assert!((hits[0].normal[1] - 1.0).abs() < 1e-4);
                assert!((hits[0].flags & PX_HIT_UV) != 0);
                // Check barycentric reconstruction: (1-u-v)*v0 + u*v1 + v*v2 == hit.position
                let u = hits[0].u;
                let v = hits[0].v;
                let w = 1.0 - u - v;
                let recon = [
                    w * verts[4][0] + u * verts[5][0] + v * verts[6][0],
                    w * verts[4][1] + u * verts[5][1] + v * verts[6][1],
                    w * verts[4][2] + u * verts[5][2] + v * verts[6][2],
                ];
                assert!(v3_len(v3_sub(recon, hits[0].position)) < 1e-4);

                // Multi-hit raycast returns both y=2 (dist 3) and y=0 (dist 5) sorted!
                assert_eq!(
                    geom_raycast(
                        &[-0.5, 5.0, -0.5],
                        &[0.0, -1.0, 0.0],
                        &geom as *const _ as *const c_void,
                        &orig,
                        10.0,
                        flags | PX_HIT_MESH_MULTIPLE,
                        4,
                        hits.as_mut_ptr(),
                    ),
                    2
                );
                assert!((hits[0].distance - 3.0).abs() < 1e-4);
                assert_eq!(hits[0].face_index, 2);
                assert!((hits[1].distance - 5.0).abs() < 1e-4);
                assert_eq!(hits[1].face_index, 0);

                // Backface culling from below: single-sided misses, PX_HIT_MESH_BOTH_SIDES hits!
                assert_eq!(
                    geom_raycast(
                        &[-0.5, -3.0, -0.5],
                        &[0.0, 1.0, 0.0],
                        &geom as *const _ as *const c_void,
                        &orig,
                        10.0,
                        flags,
                        1,
                        hits.as_mut_ptr(),
                    ),
                    0
                );
                assert_eq!(
                    geom_raycast(
                        &[-0.5, -3.0, -0.5],
                        &[0.0, 1.0, 0.0],
                        &geom as *const _ as *const c_void,
                        &orig,
                        10.0,
                        flags | PX_HIT_MESH_BOTH_SIDES,
                        1,
                        hits.as_mut_ptr(),
                    ),
                    1
                );
                assert!((hits[0].distance - 3.0).abs() < 1e-4);
                assert!((hits[0].normal[1] - (-1.0)).abs() < 1e-4);

                // 4. Overlap & penetration (Sphere, Box, Capsule, ConvexMesh vs TriangleMesh)
                let sphere = PxSphereGeometry {
                    geom_type: PX_GEOM_SPHERE,
                    radius: 1.0,
                };
                let bx = PxBoxGeometry {
                    geom_type: PX_GEOM_BOX,
                    half_extents: [0.5, 0.5, 0.5],
                };
                let cap = PxCapsuleGeometry {
                    geom_type: PX_GEOM_CAPSULE,
                    radius: 0.5,
                    half_height: 0.5,
                };
                let cube = TestConvexCube::new();
                let cm = cube.geom(PxMeshScale {
                    scale: [0.5, 0.5, 0.5],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                });

                for (g0_ptr, p0, expected_d) in [
                    (
                        &sphere as *const _ as *const c_void,
                        id_pose([0.0, 2.7, 0.0]),
                        0.3,
                    ),
                    (
                        &bx as *const _ as *const c_void,
                        id_pose([0.0, 2.3, 0.0]),
                        0.2,
                    ),
                    (
                        &cap as *const _ as *const c_void,
                        id_pose([0.0, 2.3, 0.0]),
                        0.2,
                    ),
                    (
                        &cm as *const _ as *const c_void,
                        id_pose([0.0, 2.3, 0.0]),
                        0.2,
                    ),
                ] {
                    assert_eq!(
                        geom_overlap(g0_ptr, &p0, &geom as *const _ as *const c_void, &orig),
                        1
                    );
                    let mut dir = [0.0f32; 3];
                    let mut depth = 0.0f32;
                    assert_eq!(
                        geom_compute_penetration(
                            &mut dir,
                            &mut depth,
                            g0_ptr,
                            &p0,
                            &geom as *const _ as *const c_void,
                            &orig,
                        ),
                        1
                    );
                    assert!(
                        (depth - expected_d).abs() < 1e-2,
                        "16bit={use_16bit} depth={depth} expected={expected_d}"
                    );
                    let mut sep = p0;
                    sep.p = v3_add(p0.p, v3_scale(dir, depth + 2e-3));
                    assert_eq!(
                        geom_overlap(g0_ptr, &sep, &geom as *const _ as *const c_void, &orig),
                        0
                    );
                }

                // TriangleMesh vs TriangleMesh cleanly returns 0 per PhysX 3.4 spec.
                assert_eq!(
                    geom_overlap(
                        &geom as *const _ as *const c_void,
                        &orig,
                        &geom as *const _ as *const c_void,
                        &orig,
                    ),
                    0
                );

                // 5. Sweep Sphere & Box & ConvexMesh downward onto y=2 quad from y=6.
                let mut shit: PxSweepHit = std::mem::zeroed();
                let p_hi = id_pose([-0.5, 6.0, -0.5]);
                assert_eq!(
                    geom_sweep(
                        &[0.0, -1.0, 0.0],
                        10.0,
                        &sphere as *const _ as *const c_void,
                        &p_hi,
                        &geom as *const _ as *const c_void,
                        &orig,
                        &mut shit,
                        flags,
                        0.0,
                    ),
                    1
                );
                assert!((shit.distance - 3.0).abs() < 1e-3);
                assert!((shit.normal[1] - 1.0).abs() < 1e-3);
                assert_eq!(shit.face_index, 2);

                assert_eq!(
                    geom_sweep(
                        &[0.0, -1.0, 0.0],
                        10.0,
                        &bx as *const _ as *const c_void,
                        &p_hi,
                        &geom as *const _ as *const c_void,
                        &orig,
                        &mut shit,
                        flags,
                        0.0,
                    ),
                    1
                );
                assert!((shit.distance - 3.5).abs() < 1e-2, "box dist={}", shit.distance);
                assert!((shit.normal[1] - 1.0).abs() < 1e-2);
            }
        }
    }

    #[test]
    fn cooked_heightfield_queries() {
        unsafe {
            // 4x4 heightfield (3x3 cells), rowScale=2, colScale=2, heightScale=0.5, thickness=-2.0.
            // Cell (1, 1) is a hole (both triangles eHOLE).
            // All non-hole heights = 2 (world y = 1.0), except row 3 has height = 6 (world y = 3.0)
            // creating a sloped ramp across row 2 -> 3.
            let rows = 4u32;
            let cols = 4u32;
            let mut samples = vec![
                PxHeightFieldSample {
                    height: 2,
                    material_index0: 0,
                    material_index1: 0,
                };
                (rows * cols) as usize
            ];
            for c in 0..cols as usize {
                samples[3 * cols as usize + c].height = 6;
            }
            // Set tessFlag on cell (0, 0) and mark cell (1, 1) as a hole.
            samples[0].material_index0 = 0x80;
            samples[1 * cols as usize + 1].material_index0 = PX_HEIGHTFIELD_HOLE;
            samples[1 * cols as usize + 1].material_index1 = PX_HEIGHTFIELD_HOLE;

            let hf = TestHeightField::new(rows, cols, samples, -2.0);
            let hfg = hf.geom(0.5, 2.0, 2.0, 0);
            let orig = id_pose([0.0, 0.0, 0.0]);

            // 1. World bounds: X=[0,6], Y=[1.0 + (-2.0), 3.0] = [-1.0, 3.0], Z=[0,6].
            let mut b = PxBounds3::empty();
            geom_get_world_bounds(&mut b, &hfg as *const _ as *const c_void, &orig, 1.0);
            assert!((b.minimum[0] - 0.0).abs() < 1e-4);
            assert!((b.maximum[0] - 6.0).abs() < 1e-4);
            assert!((b.minimum[1] - (-1.0)).abs() < 1e-4);
            assert!((b.maximum[1] - 3.0).abs() < 1e-4);
            assert!((b.maximum[2] - 6.0).abs() < 1e-4);

            // 2. Point distance above flat cell (0, 0) at (1.0, 4.0, 1.0) -> surface y=1.0 -> d2 = 9.0.
            let mut cp = [0.0f32; 3];
            let d2 = geom_point_distance(
                &[1.0, 4.0, 1.0],
                &hfg as *const _ as *const c_void,
                &orig,
                &mut cp,
            );
            assert!((d2 - 9.0).abs() < 1e-4, "d2={d2}");
            assert!((cp[1] - 1.0).abs() < 1e-4);

            // 3. Raycast hitting flat cell (0, 0) at x=0.5, z=0.5 -> y=1.0, dist=4.0, normal +Y.
            let flags = PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE | PX_HIT_UV;
            let mut rhit: PxRaycastHit = std::mem::zeroed();
            assert_eq!(
                geom_raycast(
                    &[0.5, 5.0, 0.5],
                    &[0.0, -1.0, 0.0],
                    &hfg as *const _ as *const c_void,
                    &orig,
                    10.0,
                    flags,
                    1,
                    &mut rhit,
                ),
                1
            );
            assert!((rhit.distance - 4.0).abs() < 1e-4);
            assert!((rhit.normal[1] - 1.0).abs() < 1e-4);
            assert!(rhit.face_index <= 1);

            // Raycast straight down through hole cell (1, 1) at x=3.0, z=3.0 -> MISS!
            assert_eq!(
                geom_raycast(
                    &[3.0, 5.0, 3.0],
                    &[0.0, -1.0, 0.0],
                    &hfg as *const _ as *const c_void,
                    &orig,
                    10.0,
                    flags,
                    1,
                    &mut rhit,
                ),
                0
            );

            // Raycast hitting sloped ramp cell (2, 0) at x=5.0, z=0.5 (midpoint of x in [4,6], y in [1,3] -> y=2.0).
            assert_eq!(
                geom_raycast(
                    &[5.0, 5.0, 0.5],
                    &[0.0, -1.0, 0.0],
                    &hfg as *const _ as *const c_void,
                    &orig,
                    10.0,
                    flags,
                    1,
                    &mut rhit,
                ),
                1
            );
            assert!((rhit.distance - 3.0).abs() < 1e-4, "ramp dist={}", rhit.distance);
            assert!((rhit.position[1] - 2.0).abs() < 1e-4);
            let cell_2_0 = 2 * cols + 0;
            assert!(rhit.face_index == cell_2_0 * 2 || rhit.face_index == cell_2_0 * 2 + 1);

            // 4. Overlap & Penetration against HeightField (Sphere, Box) + unsupported pairs return 0.
            let sphere = PxSphereGeometry {
                geom_type: PX_GEOM_SPHERE,
                radius: 1.0,
            };
            let p_sp = id_pose([1.0, 1.6, 1.0]); // surface y=1.0 -> penetration 0.4 along +Y
            assert_eq!(
                geom_overlap(
                    &sphere as *const _ as *const c_void,
                    &p_sp,
                    &hfg as *const _ as *const c_void,
                    &orig,
                ),
                1
            );
            let mut dir = [0.0f32; 3];
            let mut depth = 0.0f32;
            assert_eq!(
                geom_compute_penetration(
                    &mut dir,
                    &mut depth,
                    &sphere as *const _ as *const c_void,
                    &p_sp,
                    &hfg as *const _ as *const c_void,
                    &orig,
                ),
                1
            );
            assert!((depth - 0.4).abs() < 1e-3);
            assert!((dir[1] - 1.0).abs() < 1e-3);
            let mut sep = p_sp;
            sep.p = v3_add(p_sp.p, v3_scale(dir, depth + 2e-3));
            assert_eq!(
                geom_overlap(
                    &sphere as *const _ as *const c_void,
                    &sep,
                    &hfg as *const _ as *const c_void,
                    &orig,
                ),
                0
            );

            // HeightField vs HeightField and HeightField vs TriangleMesh return 0 cleanly.
            assert_eq!(
                geom_overlap(
                    &hfg as *const _ as *const c_void,
                    &orig,
                    &hfg as *const _ as *const c_void,
                    &orig,
                ),
                0
            );
            let tm = TestTriMesh::new(
                vec![[0.0, 1.0, 0.0], [0.0, 1.0, 2.0], [2.0, 1.0, 0.0]],
                &[[0, 1, 2]],
                false,
                None,
            );
            let tmg = tm.geom(id_scale(), 0);
            assert_eq!(
                geom_overlap(
                    &hfg as *const _ as *const c_void,
                    &orig,
                    &tmg as *const _ as *const c_void,
                    &orig,
                ),
                0
            );

            // 5. Sweep Sphere downwards onto flat cell (0, 0) from y=5.0 -> hits y=1.0 at dist=3.0.
            let mut shit: PxSweepHit = std::mem::zeroed();
            let p_above = id_pose([1.0, 5.0, 1.0]);
            assert_eq!(
                geom_sweep(
                    &[0.0, -1.0, 0.0],
                    10.0,
                    &sphere as *const _ as *const c_void,
                    &p_above,
                    &hfg as *const _ as *const c_void,
                    &orig,
                    &mut shit,
                    flags,
                    0.0,
                ),
                1
            );
            assert!((shit.distance - 3.0).abs() < 1e-3);
            assert!((shit.normal[1] - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn px_mesh_query_get_triangle_overlap_and_sweep() {
        unsafe {
            // 2-triangle quad in XZ at y=0 sharing diagonal edge (1, 2):
            // tri 0 = (0, 1, 2): edges (0,1), (1,2), (2,0) -> only edge 1 shared with tri 1!
            // tri 1 = (2, 1, 3): edges (2,1), (1,3), (3,2) -> only edge 0 shared with tri 0!
            let verts = vec![
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 2.0],
                [2.0, 0.0, 0.0],
                [2.0, 0.0, 2.0],
            ];
            let tris = [[0, 1, 2], [2, 1, 3]];
            let tm = TestTriMesh::new(verts, &tris, true, None);
            let scale = PxMeshScale {
                scale: [2.0, 1.0, 2.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
            };
            let tmg = tm.geom(scale, 0);
            let pose = id_pose([10.0, 5.0, 0.0]);

            // 1. PxMeshQuery::getTriangle (computed adjacency + scale + pose)
            let mut tri_out = [0.0f32; 9];
            let mut vidx = [0u32; 3];
            let mut adj = [0u32; 3];
            mesh_get_triangle(
                &tmg as *const _ as *const c_void,
                &pose,
                0,
                &mut tri_out,
                &mut vidx,
                &mut adj,
            );
            assert_eq!(vidx, [0, 1, 2]);
            assert_eq!(adj, [EOL, 1, EOL]);
            assert!((tri_out[0] - 10.0).abs() < 1e-4 && (tri_out[1] - 5.0).abs() < 1e-4);
            assert!((tri_out[5] - 4.0).abs() < 1e-4); // v1.z = 2*2 = 4
            assert!((tri_out[6] - 14.0).abs() < 1e-4); // v2.x = 10 + 2*2 = 14

            // Negative determinant scale swaps v1<->v2, vidx[1]<->vidx[2], adj[0]<->adj[2]!
            let neg_tmg = tm.geom(
                PxMeshScale {
                    scale: [-1.0, 1.0, 1.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                },
                0,
            );
            mesh_get_triangle(
                &neg_tmg as *const _ as *const c_void,
                &pose,
                1,
                &mut tri_out,
                &mut vidx,
                &mut adj,
            );
            assert_eq!(vidx, [2, 3, 1]);
            // For swapped tri 1 = (2, 3, 1): edge 0=(2,3) boundary, edge 1=(3,1) boundary, edge 2=(1,2) -> tri 0!
            assert_eq!(adj, [EOL, EOL, 0]);

            // 2. PxMeshQuery::findOverlapTriangleMesh with pagination and overflow
            let sphere = PxSphereGeometry {
                geom_type: PX_GEOM_SPHERE,
                radius: 2.0,
            };
            let sp_pose = id_pose([12.0, 5.5, 2.0]); // overlaps both tri 0 and tri 1
            let mut results = [99u32; 4];
            let mut overflow = 0u8;

            // First page of max_results = 1 -> returns 1, sets overflow = 1.
            let n1 = mesh_find_overlap_triangle_mesh(
                &sphere as *const _ as *const c_void,
                &sp_pose,
                &tmg as *const _ as *const c_void,
                &pose,
                results.as_mut_ptr(),
                1,
                0,
                &mut overflow,
            );
            assert_eq!(n1, 1);
            assert_eq!(results[0], 0);
            assert_eq!(overflow, 1);

            // Second page with start_index = 1 -> returns 1 (tri 1), overflow = 0.
            let n2 = mesh_find_overlap_triangle_mesh(
                &sphere as *const _ as *const c_void,
                &sp_pose,
                &tmg as *const _ as *const c_void,
                &pose,
                results.as_mut_ptr(),
                4,
                1,
                &mut overflow,
            );
            assert_eq!(n2, 1);
            assert_eq!(results[0], 1);
            assert_eq!(overflow, 0);

            // 3. PxMeshQuery::sweep against PxTriangle array
            let tri_array: [[f32; 9]; 2] = [
                // tri 0 at y = 0, normal +Y
                [-5.0, 0.0, -5.0, -5.0, 0.0, 5.0, 5.0, 0.0, -5.0],
                // tri 1 at y = 2, normal +Y (closer to swept sphere at y = 6!)
                [-5.0, 2.0, -5.0, -5.0, 2.0, 5.0, 5.0, 2.0, -5.0],
            ];
            let sw_sphere = PxSphereGeometry {
                geom_type: PX_GEOM_SPHERE,
                radius: 1.0,
            };
            let sw_pose = id_pose([-1.0, 6.0, -1.0]);
            let mut hit: PxSweepHit = std::mem::zeroed();
            let flags = PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE;
            let cached = 1u32;

            assert_eq!(
                mesh_sweep(
                    &[0.0, -1.0, 0.0],
                    10.0,
                    &sw_sphere as *const _ as *const c_void,
                    &sw_pose,
                    tri_array.len() as u32,
                    tri_array.as_ptr(),
                    &mut hit,
                    flags,
                    &cached,
                    0.0,
                    0,
                ),
                1
            );
            assert_eq!(hit.face_index, 1);
            assert!((hit.distance - 3.0).abs() < 1e-3, "dist={}", hit.distance);
            assert!((hit.normal[1] - 1.0).abs() < 1e-3);
            assert!((hit.position[1] - 2.0).abs() < 1e-3);

            // Backface sweep from below: double_sided=0 misses, double_sided=1 hits tri 0 at y=0!
            let sw_below = id_pose([-1.0, -4.0, -1.0]);
            assert_eq!(
                mesh_sweep(
                    &[0.0, 1.0, 0.0],
                    10.0,
                    &sw_sphere as *const _ as *const c_void,
                    &sw_below,
                    tri_array.len() as u32,
                    tri_array.as_ptr(),
                    &mut hit,
                    flags,
                    std::ptr::null(),
                    0.0,
                    0,
                ),
                0
            );
            assert_eq!(
                mesh_sweep(
                    &[0.0, 1.0, 0.0],
                    10.0,
                    &sw_sphere as *const _ as *const c_void,
                    &sw_below,
                    tri_array.len() as u32,
                    tri_array.as_ptr(),
                    &mut hit,
                    flags,
                    std::ptr::null(),
                    0.25,
                    1,
                ),
                1
            );
            assert_eq!(hit.face_index, 0);
            // Distance = 4.0 - (radius 1.0 + inflation 0.25) = 2.75!
            assert!((hit.distance - 2.75).abs() < 1e-3, "dist={}", hit.distance);
            assert!((hit.normal[1] - (-1.0)).abs() < 1e-3);
        }
    }

    #[test]
    fn cooked_edge_cases_unaligned_rotated_and_nulls() {
        unsafe {
            // 1. Precomputed mAdjacencies + negative scale swap in PxMeshQuery::getTriangle.
            let verts = vec![
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 1.0],
            ];
            let tris = [[0, 1, 2], [2, 1, 3]];
            let precomp_adj = vec![10, 1, 20, 0, 30, 40];
            let tm = TestTriMesh::new(verts, &tris, false, Some(precomp_adj));
            let tmg = tm.geom(
                PxMeshScale {
                    scale: [-1.0, 1.0, 1.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                },
                0,
            );
            let orig = id_pose([0.0, 0.0, 0.0]);
            let mut adj_out = [0u32; 3];
            mesh_get_triangle(
                &tmg as *const _ as *const c_void,
                &orig,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut adj_out,
            );
            assert_eq!(adj_out, [20, 1, 10]);

            // 2. Unaligned (+1 byte offset) geometry, pose, and hit structs.
            let tmg_pos = tm.geom(id_scale(), 0);
            let mut unaligned_geom = [0u8; std::mem::size_of::<PxTriangleMeshGeometry>() + 1];
            std::ptr::copy_nonoverlapping(
                &tmg_pos as *const _ as *const u8,
                unaligned_geom.as_mut_ptr().add(1),
                std::mem::size_of::<PxTriangleMeshGeometry>(),
            );
            let mut unaligned_pose = [0u8; std::mem::size_of::<PxTransform>() + 1];
            std::ptr::copy_nonoverlapping(
                &orig as *const _ as *const u8,
                unaligned_pose.as_mut_ptr().add(1),
                std::mem::size_of::<PxTransform>(),
            );
            let mut unaligned_hit = [0u8; std::mem::size_of::<PxRaycastHit>() + 1];
            let count = geom_raycast(
                &[0.25, 3.0, 0.25],
                &[0.0, -1.0, 0.0],
                unaligned_geom.as_ptr().add(1) as *const c_void,
                unaligned_pose.as_ptr().add(1) as *const PxTransform,
                10.0,
                PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE | PX_HIT_UV,
                1,
                unaligned_hit.as_mut_ptr().add(1) as *mut PxRaycastHit,
            );
            assert_eq!(count, 1);
            let hit = std::ptr::read_unaligned(
                unaligned_hit.as_ptr().add(1) as *const PxRaycastHit
            );
            assert!((hit.distance - 3.0).abs() < 1e-4);
            assert_eq!(hit.face_index, 0);

            // 3. HeightField pointDistance directly over a hole finds nearest non-hole cell.
            let mut samples = vec![
                PxHeightFieldSample {
                    height: 0,
                    material_index0: 0,
                    material_index1: 0,
                };
                16
            ];
            samples[1 * 4 + 1].material_index0 = PX_HEIGHTFIELD_HOLE;
            samples[1 * 4 + 1].material_index1 = PX_HEIGHTFIELD_HOLE;
            let hf = TestHeightField::new(4, 4, samples, -1.0);
            let hfg = hf.geom(1.0, 1.0, 1.0, 0);
            let mut cp = [0.0f32; 3];
            // Center of hole cell (1,1) is (1.5, 0.0, 1.5); nearest boundary edge is 0.5 away -> d2 = 0.25!
            let d2 = geom_point_distance(
                &[1.5, 0.0, 1.5],
                &hfg as *const _ as *const c_void,
                &orig,
                &mut cp,
            );
            assert!((d2 - 0.25).abs() < 1e-4, "hole d2={d2} cp={cp:?}");

            // 4. Huge f32::MAX sweep distance + Box/ConvexMesh PxMeshQuery::sweep + eMTD overlap.
            let tri_floor: [[f32; 9]; 1] = [[-5.0, 0.0, -5.0, -5.0, 0.0, 5.0, 5.0, 0.0, -5.0]];
            let cube = TestConvexCube::new();
            let cm = cube.geom(id_scale());
            let mut shit: PxSweepHit = std::mem::zeroed();
            let p_hi = id_pose([-1.0, 5.0, -1.0]);
            assert_eq!(
                mesh_sweep(
                    &[0.0, -1.0, 0.0],
                    f32::MAX,
                    &cm as *const _ as *const c_void,
                    &p_hi,
                    1,
                    tri_floor.as_ptr(),
                    &mut shit,
                    PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE,
                    std::ptr::null(),
                    0.0,
                    0,
                ),
                1
            );
            assert!((shit.distance - 4.0).abs() < 1e-2, "huge dist={}", shit.distance);
            assert!((shit.normal[1] - 1.0).abs() < 1e-2);

            let p_pen = id_pose([-1.0, 0.6, -1.0]); // cube bottom at -0.4 -> MTD depth -0.4
            assert_eq!(
                mesh_sweep(
                    &[0.0, -1.0, 0.0],
                    5.0,
                    &cm as *const _ as *const c_void,
                    &p_pen,
                    1,
                    tri_floor.as_ptr(),
                    &mut shit,
                    PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE | PX_HIT_MTD,
                    std::ptr::null(),
                    0.0,
                    0,
                ),
                1
            );
            assert!((shit.distance - (-0.4)).abs() < 1e-2, "mtd dist={}", shit.distance);

            // 5. Null & invalid geometry pointers return clean failure values without panicking.
            let invalid_type = 99i32;
            let mut b = PxBounds3::empty();
            geom_get_world_bounds(&mut b, &invalid_type as *const _ as *const c_void, &orig, 1.0);
            assert!(b.is_empty());
            assert_eq!(
                geom_point_distance(
                    &[0.0, 0.0, 0.0],
                    std::ptr::null(),
                    &orig,
                    std::ptr::null_mut(),
                ),
                -1.0
            );
            assert_eq!(geom_overlap(std::ptr::null(), &orig, std::ptr::null(), &orig), 0);
            assert_eq!(
                geom_compute_penetration(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &orig,
                    std::ptr::null(),
                    &orig,
                ),
                0
            );
            let mut rhit: PxRaycastHit = std::mem::zeroed();
            assert_eq!(
                geom_raycast(
                    &[0.0, 0.0, 0.0],
                    &[1.0, 0.0, 0.0],
                    std::ptr::null(),
                    &orig,
                    10.0,
                    PX_HIT_DISTANCE,
                    1,
                    &mut rhit,
                ),
                0
            );
            assert_eq!(
                geom_sweep(
                    &[1.0, 0.0, 0.0],
                    10.0,
                    std::ptr::null(),
                    &orig,
                    std::ptr::null(),
                    &orig,
                    &mut shit,
                    PX_HIT_DISTANCE,
                    0.0,
                ),
                0
            );
            let mut ovf = 1u8;
            assert_eq!(
                mesh_find_overlap_triangle_mesh(
                    std::ptr::null(),
                    &orig,
                    std::ptr::null(),
                    &orig,
                    std::ptr::null_mut(),
                    0,
                    0,
                    &mut ovf,
                ),
                0
            );
            assert_eq!(ovf, 0);
            assert_eq!(
                mesh_sweep(
                    &[1.0, 0.0, 0.0],
                    10.0,
                    std::ptr::null(),
                    &orig,
                    0,
                    std::ptr::null(),
                    &mut shit,
                    PX_HIT_DISTANCE,
                    std::ptr::null(),
                    0.0,
                    0,
                ),
                0
            );
        }
    }

    #[test]
    fn heightfield_overflow_regression_guards() {
        unsafe {
            let orig = id_pose([0.0, 0.0, 0.0]);
            let samples = vec![
                PxHeightFieldSample {
                    height: 0,
                    material_index0: 0,
                    material_index1: 0,
                };
                9
            ];
            let hf = TestHeightField::new(3, 3, samples, -1.0);

            // 1. geom_point_distance: dist / row_scale exceeds isize::MAX while best_sq < f32::MAX.
            let hfg_unit = hf.geom(1.0, 1.0, 1.0, 0);
            let mut cp = [0.0f32; 3];
            let d2_far = geom_point_distance(
                &[1e19, 0.0, 0.0],
                &hfg_unit as *const _ as *const c_void,
                &orig,
                &mut cp,
            );
            assert!(d2_far.is_finite() && d2_far > 0.0, "d2_far={d2_far}");
            assert!((cp[0] - 2.0).abs() < 1e-4, "cp={cp:?}");

            // Also with tiny scale and positive r_seed/c_seed (rs + r_rad / cs + c_rad saturation).
            let hfg_tiny = hf.geom(1.0, 1e-10, 1e-10, 0);
            let d2_tiny = geom_point_distance(
                &[1e10, 0.0, 1e10],
                &hfg_tiny as *const _ as *const c_void,
                &orig,
                &mut cp,
            );
            assert!(d2_tiny.is_finite() && d2_tiny > 0.0, "d2_tiny={d2_tiny}");

            // 2. geom_raycast: extreme far ray origin + tiny scale saturating i64::MIN/i64::MAX
            //    must use saturating_sub/saturating_add without panicking or wrapping.
            let hfg_micro = hf.geom(1.0, 1e-11, 1e-11, 0);
            let mut rhit: PxRaycastHit = std::mem::zeroed();
            let _ = geom_raycast(
                &[-1e30, 1.0, -1e30],
                &[1.0, 0.0, 0.0],
                &hfg_micro as *const _ as *const c_void,
                &orig,
                f32::MAX,
                PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE,
                1,
                &mut rhit,
            );
            let _ = geom_raycast(
                &[1e30, 0.0, 1e30],
                &[-1.0, 0.0, 0.0],
                &hfg_micro as *const _ as *const c_void,
                &orig,
                f32::MAX,
                PX_HIT_POSITION | PX_HIT_NORMAL | PX_HIT_DISTANCE,
                1,
                &mut rhit,
            );

            // 3. HeightFieldView::from_raw rejects dimensions whose sample byte size overflows
            //    usize/isize::MAX or whose triangle face indices (cell * 2 + 1) overflow u32.
            let dummy_sample = PxHeightFieldSample {
                height: 0,
                material_index0: 0,
                material_index1: 0,
            };
            for (bad_rows, bad_cols) in [
                (0x8000_0000u32, 0x8000_0000u32), // rows*cols*4 overflows usize
                (0x8000_0000u32, 0x4000_0000u32), // rows*cols*4 > isize::MAX
                (0x0001_0000u32, 0x0001_0000u32), // total > u32::MAX / 2 (cell*2 overflows u32)
            ] {
                let mut raw_hf = [0u8; 0x88];
                std::ptr::write_unaligned(raw_hf.as_mut_ptr().add(0x08) as *mut u16, 1u16);
                std::ptr::write_unaligned(raw_hf.as_mut_ptr().add(0x38) as *mut u32, bad_rows);
                std::ptr::write_unaligned(raw_hf.as_mut_ptr().add(0x3c) as *mut u32, bad_cols);
                std::ptr::write_unaligned(
                    raw_hf.as_mut_ptr().add(0x50) as *mut *const PxHeightFieldSample,
                    &dummy_sample as *const PxHeightFieldSample,
                );
                let bad_geom = PxHeightFieldGeometry {
                    geom_type: PX_GEOM_HEIGHTFIELD,
                    _pad0: 0,
                    height_field: raw_hf.as_ptr(),
                    height_scale: 1.0,
                    row_scale: 1.0,
                    column_scale: 1.0,
                    height_field_flags: 0,
                    _pad1: [0; 3],
                };
                assert!(HeightFieldView::from_raw(raw_hf.as_ptr()).is_none());
                let mut b = PxBounds3::empty();
                geom_get_world_bounds(&mut b, &bad_geom as *const _ as *const c_void, &orig, 1.0);
                assert!(b.is_empty());
                assert_eq!(
                    geom_point_distance(
                        &[0.0, 0.0, 0.0],
                        &bad_geom as *const _ as *const c_void,
                        &orig,
                        std::ptr::null_mut(),
                    ),
                    -1.0
                );
                assert_eq!(
                    geom_raycast(
                        &[0.0, 5.0, 0.0],
                        &[0.0, -1.0, 0.0],
                        &bad_geom as *const _ as *const c_void,
                        &orig,
                        10.0,
                        PX_HIT_DISTANCE,
                        1,
                        &mut rhit,
                    ),
                    0
                );
            }
        }
    }
}
