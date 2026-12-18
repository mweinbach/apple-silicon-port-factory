//! Root arguments → Metal Shader Converter top-level argument buffers.
//!
//! `SetCompute/GraphicsRoot*` write into a CPU image of the root
//! signature's top-level argument buffer ([`RootState`]). Before each
//! dispatch/draw that follows a change, the image is copied into the command
//! allocator's [`UploadRing`] and its GPU address is bound at
//! `kIRArgumentBufferBindPoint` in the list's `MTL4ArgumentTable` (tables
//! are snapshotted per draw/dispatch, so one table per list is enough).

use super::resource::MtlBuffer;
use dxil_metal::root_signature::RootSignature;
use dxil_metal::root_signature::{RootParameterLayoutKind, StaticSampler, TopLevelArgumentBuffer};
use dxil_metal::runtime::DescriptorTableEntry;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

// ---------------------------------------------------------------------------
// Upload ring (per command allocator)
// ---------------------------------------------------------------------------

const CHUNK: usize = 1 << 20;

struct RingChunk {
    buf: Retained<MtlBuffer>,
    gpu_va: u64,
    cpu_ptr: *mut u8,
    cap: usize,
    private_storage: bool,
}
unsafe impl Send for RingChunk {}

impl Drop for RingChunk {
    fn drop(&mut self) {
        super::device::note_ring_free(self.cap as u64);
        if let Some(dev) = super::device() {
            dev.remove_resident(ProtocolObject::from_ref(&*self.buf));
        }
    }
}

struct RingPool {
    /// Resident `StorageModeShared` chunks sorted ascending by `cap`.
    shared: Vec<RingChunk>,
    /// Resident `StorageModePrivate` chunks sorted ascending by `cap`.
    private: Vec<RingChunk>,
}

impl RingPool {
    const fn new() -> Self {
        Self { shared: Vec::new(), private: Vec::new() }
    }

    #[inline]
    fn bucket_mut(&mut self, private: bool) -> &mut Vec<RingChunk> {
        if private {
            &mut self.private
        } else {
            &mut self.shared
        }
    }

    #[inline]
    fn insert_sorted(bucket: &mut Vec<RingChunk>, c: RingChunk) {
        let pos = bucket.partition_point(|x| x.cap < c.cap);
        bucket.insert(pos, c);
    }

    #[inline]
    fn take_best_fit(&mut self, private: bool, min_cap: usize, max_cap: usize) -> Option<RingChunk> {
        let b = self.bucket_mut(private);
        let pos = b.partition_point(|c| c.cap < min_cap);
        if pos < b.len() && b[pos].cap <= max_cap {
            Some(b.remove(pos))
        } else {
            None
        }
    }

    /// Keep the largest chunks up to `max_bytes` (preserving at least one when
    /// `keep_at_least_one` is set) without temporary index vectors.
    fn trim_bucket(
        bucket: &mut Vec<RingChunk>,
        max_bytes: u64,
        keep_at_least_one: bool,
        dropped: &mut Vec<RingChunk>,
    ) {
        let mut kept_bytes = 0u64;
        let mut i = bucket.len();
        while i > 0 {
            i -= 1;
            let b = bucket[i].cap as u64;
            if (keep_at_least_one && kept_bytes == 0) || kept_bytes.saturating_add(b) <= max_bytes {
                kept_bytes = kept_bytes.saturating_add(b);
            } else {
                dropped.push(bucket.remove(i));
            }
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.shared.is_empty() && self.private.is_empty()
    }
}

/// Process-wide pool of resident `UploadRing` chunks (shared upload + private GPU scratch),
/// eliminating per-frame `newBuffer` + `MTLResidencySet::commit()` churn across allocator resets.
static RING_POOL: Mutex<RingPool> = Mutex::new(RingPool::new());

/// Compute the per-storage-mode byte cap for [`RING_POOL`]: generous on macOS,
/// right-sized on iOS so steady-state upload & ICB scratch chunks never thrash residency
/// (`res_commit == 0`) without inflating `phys_footprint` into the XNU VM compressor band.
fn ring_pool_budget_bytes() -> u64 {
    if !cfg!(target_os = "ios") {
        return 128 << 20;
    }
    if let Some(avail) = super::device::available_headroom_bytes() {
        let total = super::device::process_phys_footprint().saturating_add(avail);
        if total > (6656 << 20) {
            return 24 << 20;
        }
    }
    16 << 20
}

/// Return chunks to [`RING_POOL`], keeping the most useful chunks within `budget_bytes` per
/// storage mode (`shared` vs `private`) and deferring release of any surplus.
fn return_ring_chunks_to_pool(chunks: &mut Vec<RingChunk>) {
    if chunks.is_empty() {
        return;
    }
    let cap_bytes = ring_pool_budget_bytes();
    let mut dropped = Vec::new();
    if let Ok(mut p) = RING_POOL.lock() {
        let mut touched_shared = false;
        let mut touched_private = false;
        for c in chunks.drain(..) {
            if c.private_storage {
                touched_private = true;
                RingPool::insert_sorted(&mut p.private, c);
            } else {
                touched_shared = true;
                RingPool::insert_sorted(&mut p.shared, c);
            }
        }
        if touched_shared {
            RingPool::trim_bucket(&mut p.shared, cap_bytes, true, &mut dropped);
        }
        if touched_private {
            RingPool::trim_bucket(&mut p.private, cap_bytes, true, &mut dropped);
        }
    }
    if !dropped.is_empty() {
        super::queue::defer_release_all(dropped);
    }
}

/// Release all idle pooled `UploadRing` buffers back to Metal/XNU once active queues drain.
pub fn trim_pool() -> usize {
    let mut dropped = Vec::new();
    if let Ok(mut p) = RING_POOL.lock() {
        dropped.append(&mut p.shared);
        dropped.append(&mut p.private);
    }
    let n = dropped.len();
    if !dropped.is_empty() {
        super::queue::defer_release_all(dropped);
    }
    n
}

/// Trim idle pooled `UploadRing` buffers down to `max_bytes_per_mode` per storage mode.
pub fn trim_pool_keep(max_bytes_per_mode: u64) -> usize {
    let mut dropped = Vec::new();
    if let Ok(mut p) = RING_POOL.lock() {
        RingPool::trim_bucket(&mut p.shared, max_bytes_per_mode, false, &mut dropped);
        RingPool::trim_bucket(&mut p.private, max_bytes_per_mode, false, &mut dropped);
    }
    let n = dropped.len();
    if !dropped.is_empty() {
        super::queue::defer_release_all(dropped);
    }
    n
}

/// Linear allocator of resident GPU memory (shared CPU-upload or private GPU-only scratch).
/// Reset with its command allocator (D3D12 guarantees the GPU is done with it then).
pub struct UploadRing {
    // Drain before recycling mapped status words or releasing linked states.
    pub(crate) rt_dispatches: Vec<crate::rt::native::Pending>,
    chunks: Vec<RingChunk>,
    cur: usize,
    off: usize,
    private_storage: bool,
}
unsafe impl Send for UploadRing {}

impl Default for UploadRing {
    fn default() -> Self {
        UploadRing { chunks: Vec::new(), cur: 0, off: 0, private_storage: false, rt_dispatches: Vec::new() }
    }
}

impl UploadRing {
    #[cfg(target_os = "macos")]
    pub(crate) fn capture_source(&self, va: u64, len: usize) -> Option<(Retained<MtlBuffer>, usize)> {
        self.chunks.iter().find_map(|chunk| {
            let off = va.checked_sub(chunk.gpu_va)? as usize;
            (off.checked_add(len)? <= chunk.cap).then(|| (chunk.buf.clone(), off))
        })
    }

    /// Create a GPU-only (`StorageModePrivate`) scratch ring for GPU-written/GPU-read
    /// transient buffers (e.g. `ExecuteIndirect` ICB expansion scratch). Never call
    /// [`Self::upload`] or dereference the CPU pointer returned by [`Self::alloc`] on it.
    pub fn new_gpu_scratch() -> Self {
        UploadRing { chunks: Vec::new(), cur: 0, off: 0, private_storage: true, rt_dispatches: Vec::new() }
    }

    /// Rewind the cursor to offset 0 without dropping chunks (safe between closed render
    /// passes for GPU-written/GPU-read scratch buffers protected by a GPU queue WAR barrier).
    pub fn rewind(&mut self) {
        self.cur = 0;
        self.off = 0;
    }

    /// Keep up to 2 chunks `<= 2 MiB` local to this allocator and return extra or
    /// oversized chunks to the shared global `RING_POOL` so other in-flight allocators
    /// reuse them with zero `newBuffer` / `MTLResidencySet::commit()` churn.
    #[cfg(any(target_os = "ios", test))]
    fn recycle_excess_chunks(&mut self) {
        const LOCAL_KEEP_MAX: usize = 2 << 20;
        if !self.chunks.is_empty() {
            let mut kept = Vec::with_capacity(2);
            let mut returned = Vec::new();
            for c in self.chunks.drain(..) {
                if c.cap <= LOCAL_KEEP_MAX && kept.len() < 2 {
                    kept.push(c);
                } else {
                    returned.push(c);
                }
            }
            self.chunks = kept;
            if !returned.is_empty() {
                return_ring_chunks_to_pool(&mut returned);
            }
        }
    }

    pub fn reset(&mut self) {
        self.rt_dispatches.clear();
        self.cur = 0;
        self.off = 0;
        // On macOS, command allocators cycle every frame so retaining chunks locally
        // avoids both pool mutex traffic and residency-set churn (`res_commit == 0`).
        // On iOS (tight Jetsam headroom), cap per-allocator retention and recycle surplus
        // chunks through `RING_POOL` so steady-state frames still have zero residency churn.
        #[cfg(target_os = "ios")]
        self.recycle_excess_chunks();
    }

    /// Predicated direct commands synthesize their indirect arguments in
    /// this list's upload ring. These addresses have no D3D Resource owner.
    pub(super) fn contains_upload(&self, va: u64, bytes: u64) -> bool {
        self.chunks.iter().take(self.cur + 1).enumerate().any(|(i, chunk)| {
            let used = if i == self.cur { self.off } else { chunk.cap };
            va.checked_sub(chunk.gpu_va).and_then(|off| off.checked_add(bytes))
                .is_some_and(|end| end <= used as u64)
        })
    }

    /// Copy `bytes` in; returns their GPU address.
    #[inline]
    pub fn upload(&mut self, bytes: &[u8], align: usize) -> Result<u64, String> {
        debug_assert!(!self.private_storage, "UploadRing::upload called on StorageModePrivate ring");
        let (va, p) = self.alloc(bytes.len(), align)?;
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
        Ok(va)
    }

    /// Publish a fresh shared range only after filling it successfully. On error
    /// the closure must not have published the address or encoded any GPU work.
    pub(super) fn try_upload(
        &mut self,
        n: usize,
        align: usize,
        fill: impl FnOnce(u64, &mut [u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        if self.private_storage {
            return Err("CPU upload needs a shared command allocator ring".into());
        }
        let saved = (self.cur, self.off);
        let result = self.alloc(n, align).and_then(|(va, ptr)| {
            // SAFETY: alloc reserved a fresh, exclusive range of shared MTLBuffer
            // storage. The allocator keeps it resident through GPU completion.
            fill(va, unsafe { std::slice::from_raw_parts_mut(ptr, n) })?;
            Ok(va)
        });
        if result.is_err() {
            (self.cur, self.off) = saved;
        }
        result
    }

    /// Reserve `n` bytes (contents undefined, e.g. GPU-written scratch);
    /// returns `(GPU address, CPU pointer)` (`cpu_ptr` is null for `new_gpu_scratch()`).
    #[inline]
    pub fn alloc(&mut self, n: usize, align: usize) -> Result<(u64, *mut u8), String> {
        if let Some(c) = self.chunks.get(self.cur) {
            let at = self.off.next_multiple_of(align);
            if at + n <= c.cap {
                self.off = at + n;
                let ptr = if c.cpu_ptr.is_null() {
                    std::ptr::null_mut()
                } else {
                    unsafe { c.cpu_ptr.add(at) }
                };
                return Ok((c.gpu_va + at as u64, ptr));
            }
        }
        let (b, at) = self.alloc_buffer(n, align)?;
        let ptr = if self.private_storage {
            std::ptr::null_mut()
        } else {
            unsafe { (b.contents().as_ptr() as *mut u8).add(at) }
        };
        Ok((b.gpuAddress() + at as u64, ptr))
    }

    /// Reserve `n` bytes and return `(MTLBuffer, byte_offset)`.
    pub fn alloc_buffer(&mut self, n: usize, align: usize) -> Result<(Retained<MtlBuffer>, usize), String> {
        loop {
            if let Some(c) = self.chunks.get(self.cur) {
                let at = self.off.next_multiple_of(align);
                if at + n <= c.cap {
                    self.off = at + n;
                    return Ok((c.buf.clone(), at));
                }
                self.cur += 1;
                self.off = 0;
                continue;
            }
            let size = CHUNK.max(n.next_multiple_of(4096));
            // Reuse a warm resident chunk from RING_POOL (best-fit smallest chunk >= size
            // and <= size*4 so 1 MiB requests never steal giant multi-MiB chunks).
            let pooled = {
                let mut p = RING_POOL.lock().unwrap();
                p.take_best_fit(self.private_storage, size, size.saturating_mul(4))
            };
            let chunk = if let Some(c) = pooled {
                c
            } else {
                let d = super::device().ok_or("no device")?;
                let (opts, label) = if self.private_storage {
                    (
                        MTLResourceOptions::StorageModePrivate | MTLResourceOptions::HazardTrackingModeUntracked,
                        "port gpu scratch ring",
                    )
                } else {
                    (
                        MTLResourceOptions::StorageModeShared
                            | MTLResourceOptions::CPUCacheModeWriteCombined
                            | MTLResourceOptions::HazardTrackingModeUntracked,
                        "port root argument ring",
                    )
                };
                let b = d.dev.newBufferWithLength_options(size, opts).ok_or_else(|| format!("upload ring: newBuffer({size})"))?;
                b.setLabel(Some(&objc2_foundation::NSString::from_str(label)));
                d.add_resident(ProtocolObject::from_ref(&*b));
                let gpu_va = b.gpuAddress();
                let cpu_ptr = if self.private_storage {
                    std::ptr::null_mut()
                } else {
                    b.contents().as_ptr() as *mut u8
                };
                let cap = b.length();
                super::device::note_ring_alloc(cap as u64);
                RingChunk { buf: b, gpu_va, cpu_ptr, cap, private_storage: self.private_storage }
            };
            self.chunks.push(chunk);
            self.cur = self.chunks.len() - 1;
            self.off = 0;
        }
    }
}

impl Drop for UploadRing {
    fn drop(&mut self) {
        self.rt_dispatches.clear();
        if !self.chunks.is_empty() {
            // CommandAllocator guarantees GPU completion before Drop; recycle into RING_POOL
            // so future allocators reuse resident chunks without residency churn.
            return_ring_chunks_to_pool(&mut self.chunks);
        }
    }
}

struct StaticIndexBuf {
    _buf: Retained<MtlBuffer>,
    base_va: u64,
}
unsafe impl Send for StaticIndexBuf {}
unsafe impl Sync for StaticIndexBuf {}

/// Pre-allocated resident GPU addresses for the 16-byte-aligned `u16` index-type
/// uniform (`NON_INDEXED_DRAW = 0`, `UInt16 = 1`, `UInt32 = 2`) bound at
/// `ARGUMENT_BUFFER_UNIFORMS_BIND_POINT` on every draw call.
#[inline]
pub fn static_index_type_va(ir: u16) -> Result<u64, String> {
    static BUF: OnceLock<Option<StaticIndexBuf>> = OnceLock::new();
    if (ir as usize) < 4 {
        let b = BUF
            .get_or_init(|| {
                let d = super::device()?;
                let opts = MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked;
                let buf = d.dev.newBufferWithLength_options(64, opts)?;
                buf.setLabel(Some(&objc2_foundation::NSString::from_str("port static index type uniforms")));
                let ptr = buf.contents().as_ptr() as *mut u8;
                unsafe {
                    std::ptr::write_bytes(ptr, 0, 64);
                    for i in 0..4u16 {
                        std::ptr::copy_nonoverlapping(&i.to_le_bytes() as *const u8, ptr.add(i as usize * 16), 2);
                    }
                }
                d.add_resident(ProtocolObject::from_ref(&*buf));
                let base_va = buf.gpuAddress();
                Some(StaticIndexBuf { _buf: buf, base_va })
            })
            .as_ref()
            .ok_or("no device for static index type buffer")?;
        return Ok(b.base_va + (ir as u64) * 16);
    }
    Err(format!("unexpected index type uniform {ir}"))
}

/// Pre-allocated resident GPU address for Apple Metal Shader Converter's fragment ROV
/// uniform struct (`struct.UniformFramentStruct { device float* bufROG; }`), bound at
/// fragment `ARGUMENT_BUFFER_UNIFORMS_BIND_POINT` (slot 5) when a fragment shader uses
/// Rasterizer Order Views (`RasterizerOrdered*`).
///
/// Layout of the 64-byte resident buffer:
/// - `[0..8]`: GPU virtual address of `[16..64]` (`bufROG`, valid writable `device float*`)
/// - `[16..64]`: writable scratch target for MSC's `raster_order_group` synchronization store
#[inline]
pub fn static_rov_uniform_va() -> Result<u64, String> {
    static BUF: OnceLock<Option<StaticIndexBuf>> = OnceLock::new();
    let b = BUF
        .get_or_init(|| {
            let d = super::device()?;
            let opts =
                MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked;
            let buf = d.dev.newBufferWithLength_options(64, opts)?;
            buf.setLabel(Some(&objc2_foundation::NSString::from_str("port static ROV fragment uniform")));
            let base_va = buf.gpuAddress();
            let scratch_va = base_va + 16;
            let ptr = buf.contents().as_ptr() as *mut u8;
            unsafe {
                std::ptr::write_bytes(ptr, 0, 64);
                std::ptr::copy_nonoverlapping(scratch_va.to_le_bytes().as_ptr(), ptr, 8);
            }
            d.add_resident(ProtocolObject::from_ref(&*buf));
            Some(StaticIndexBuf { _buf: buf, base_va })
        })
        .as_ref()
        .ok_or("no device for static ROV uniform buffer")?;
    Ok(b.base_va)
}

/// Pre-allocated zeroed resident GPU buffer bound at `DESCRIPTOR_HEAP_BIND_POINT` (0) /
/// `SAMPLER_HEAP_BIND_POINT` (1) when a D3D12 command list draws without calling
/// `SetDescriptorHeaps` (e.g. root constants / root descriptors only). MSC's tessellation
/// and geometry emulation wrappers declare those buffer parameters unconditionally, so
/// Metal API validation requires valid buffer bindings on both slots.
#[inline]
pub fn empty_heap_va() -> Option<u64> {
    static BUF: OnceLock<Option<StaticIndexBuf>> = OnceLock::new();
    BUF.get_or_init(|| {
        let d = super::device()?;
        let opts = MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked;
        let buf = d.dev.newBufferWithLength_options(256, opts)?;
        buf.setLabel(Some(&objc2_foundation::NSString::from_str("port empty descriptor heap fallback")));
        unsafe {
            std::ptr::write_bytes(buf.contents().as_ptr() as *mut u8, 0, 256);
        }
        d.add_resident(ProtocolObject::from_ref(&*buf));
        let base_va = buf.gpuAddress();
        Some(StaticIndexBuf { _buf: buf, base_va })
    })
    .as_ref()
    .map(|b| b.base_va)
}

/// Pre-allocated resident GPU address for Apple Metal Shader Converter's fixed-function
/// tessellator lookup tables (`kIRTessellatorTablesCountsAndOffset` + `kIRTessellatorTablesLookupTable`,
/// Apache-2.0 licensed, 733,882 bytes uncompressed), bound at `TESSELLATOR_TABLES_BIND_POINT` (7)
/// for Metal 4 tessellation emulation draws.
pub fn tessellator_tables_va() -> Result<u64, String> {
    const UNCOMPRESSED_LEN: usize = 32_768 + 701_114;
    static COMPRESSED: &[u8] = include_bytes!("tessellator_tables.zlib");
    static BUF: OnceLock<Result<StaticIndexBuf, String>> = OnceLock::new();

    #[link(name = "z")]
    extern "C" {
        fn uncompress(
            dest: *mut u8,
            dest_len: *mut libc::c_ulong,
            source: *const u8,
            source_len: libc::c_ulong,
        ) -> libc::c_int;
    }

    BUF.get_or_init(|| {
        let d = super::device().ok_or("no Metal device for tessellator tables")?;
        let opts = MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked;
        let buf = d
            .dev
            .newBufferWithLength_options(UNCOMPRESSED_LEN, opts)
            .ok_or("failed to allocate tessellator tables buffer")?;
        buf.setLabel(Some(&objc2_foundation::NSString::from_str("port tessellator lookup tables")));
        let dst = buf.contents().as_ptr() as *mut u8;
        let mut dst_len = UNCOMPRESSED_LEN as libc::c_ulong;
        let rc = unsafe {
            uncompress(dst, &mut dst_len, COMPRESSED.as_ptr(), COMPRESSED.len() as libc::c_ulong)
        };
        if rc != 0 || dst_len as usize != UNCOMPRESSED_LEN {
            return Err(format!(
                "zlib uncompress tessellator tables failed: rc={rc}, len={dst_len}/{UNCOMPRESSED_LEN}"
            ));
        }
        d.add_resident(ProtocolObject::from_ref(&*buf));
        let base_va = buf.gpuAddress();
        Ok(StaticIndexBuf { _buf: buf, base_va })
    })
    .as_ref()
    .map(|b| b.base_va)
    .map_err(Clone::clone)
}

// ---------------------------------------------------------------------------
// Static samplers
// ---------------------------------------------------------------------------

pub(crate) fn static_sampler_desc(s: &StaticSampler) -> super::views::SamplerDesc {
    let border = match s.border_color {
        0 => [0.0; 4],
        1 | 3 => [0.0, 0.0, 0.0, 1.0],
        _ => [1.0; 4],
    };
    super::views::SamplerDesc {
        filter: s.filter,
        address: [s.address_u, s.address_v, s.address_w],
        mip_lod_bias: s.mip_lod_bias,
        max_anisotropy: s.max_anisotropy,
        comparison: s.comparison_func,
        border,
        min_lod: s.min_lod,
        max_lod: s.max_lod,
    }
}

// Private native replay can share a root signature with the reference
// converter. Their immutable tables must never share a layout by accident.
type SamplerKey = (u128, bool);
// Metal can intern distinct D3D descriptions to one ID. Keep each immutable
// declaration alongside the bytes it actually published. A later, unrelated
// write can make the global raw-slot interpretation ambiguous.
pub(super) struct StaticSlot {
    pub entry: DescriptorTableEntry,
    pub desc: super::views::SamplerDesc,
}

struct StaticTable {
    buffer: Retained<MtlBuffer>,
    va: u64,
    slots: Box<[Arc<StaticSlot>]>,
}

impl StaticTable {
    fn slot(&self, index: usize) -> Option<&Arc<StaticSlot>> {
        let saved = self.slots.get(index)?;
        // The buffer holds exactly slots.len() entries in declaration order.
        let actual = unsafe {
            self.buffer
                .contents()
                .cast::<DescriptorTableEntry>()
                .as_ptr()
                .add(index)
                .read_unaligned()
        };
        (actual == saved.entry).then_some(saved)
    }
}

struct SamplerTables(RwLock<HashMap<SamplerKey, StaticTable>>);
unsafe impl Send for SamplerTables {}
unsafe impl Sync for SamplerTables {}
static STATIC_TABLES: OnceLock<SamplerTables> = OnceLock::new();

/// Read the immutable slot actually bound by this root image, in declaration order.
pub(super) fn static_sampler_slot(hash: u128, va: u64, index: u32) -> Option<Arc<StaticSlot>> {
    let tables = STATIC_TABLES.get()?.0.read().unwrap();
    let table = [false, true]
        .into_iter()
        .filter_map(|native| tables.get(&(hash, native)))
        .find(|table| table.va == va)?;
    table.slot(index as usize).cloned()
}

thread_local! {
    /// Lock-free cache of static table addresses by signature hash and sampler layout.
    /// Entries live for the process lifetime and are never mutated or evicted.
    static SAMPLER_VA_TLS: RefCell<HashMap<SamplerKey, u64>> = RefCell::new(HashMap::new());
}

/// GPU address of the root signature's static sampler table (one
/// `IRDescriptorTableEntry` per sampler, declaration order), created once
/// per root signature and kept for the process lifetime.
pub fn static_sampler_table(rs: &RootSignature) -> Result<Option<u64>, String> {
    static_sampler_table_for(rs, super::native::native_sampler_layout())
}

pub(super) fn static_sampler_table_for(rs: &RootSignature, native: bool) -> Result<Option<u64>, String> {
    let samplers = &rs.desc().static_samplers;
    if samplers.is_empty() {
        return Ok(None);
    }
    let key = (rs.hash(), native);
    if let Some(va) = SAMPLER_VA_TLS.with(|c| c.borrow().get(&key).copied()) {
        return Ok(Some(va));
    }
    let t = STATIC_TABLES.get_or_init(|| SamplerTables(RwLock::new(HashMap::new())));
    if let Some(table) = t.0.read().unwrap().get(&key) {
        let va = table.va;
        SAMPLER_VA_TLS.with(|c| {
            c.borrow_mut().insert(key, va);
        });
        return Ok(Some(va));
    }
    let mut bytes = Vec::with_capacity(samplers.len() * 24);
    let mut slots = Vec::with_capacity(samplers.len());
    for s in samplers {
        let desc = static_sampler_desc(s);
        let entry = super::views::sampler_descriptor_for(&desc, native)?;
        bytes.extend_from_slice(&entry.to_bytes());
        slots.push(Arc::new(StaticSlot { entry, desc }));
    }
    let d = super::device().ok_or("no device")?;
    let b = d
        .dev
        .newBufferWithLength_options(
            bytes.len(),
            MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked,
        )
        .ok_or("newBuffer for static samplers")?;
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), b.contents().as_ptr() as *mut u8, bytes.len()) };
    b.setLabel(Some(&objc2_foundation::NSString::from_str("port static samplers")));
    let mut m = t.0.write().unwrap();
    let va = if let Some(table) = m.get(&key) {
        table.va
    } else {
        d.add_resident(ProtocolObject::from_ref(&*b));
        let a = b.gpuAddress();
        m.insert(
            key,
            StaticTable {
                buffer: b,
                va: a,
                slots: slots.into_boxed_slice(),
            },
        );
        a
    };
    drop(m);
    SAMPLER_VA_TLS.with(|c| {
        c.borrow_mut().insert(key, va);
    });
    Ok(Some(va))
}

/// Copy the exact immutable table used by the compatible shader, in declaration order.
pub(super) fn static_sampler_entries(rs: &RootSignature) -> Result<(u64, Vec<DescriptorTableEntry>), String> {
    let native = super::native::native_sampler_layout();
    let Some(va) = static_sampler_table_for(rs, native)? else {
        return Ok((0, Vec::new()));
    };
    let tables = STATIC_TABLES.get().unwrap().0.read().unwrap();
    let table = tables
        .get(&(rs.hash(), native))
        .ok_or("missing static sampler table")?;
    let entries = (0..rs.desc().static_samplers.len())
        .map(|i| {
            table
                .slot(i)
                .map(|s| s.entry)
                .ok_or("changed immutable sampler slot")
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((va, entries))
}

// ---------------------------------------------------------------------------
// Root state
// ---------------------------------------------------------------------------

/// One pipeline's (compute or graphics) root signature + argument image.
pub struct RootState {
    pub rs: Option<Arc<RootSignature>>,
    args: Option<TopLevelArgumentBuffer>,
    // Shared by linear argument encoding and native descriptor selection.
    pub(super) written: Option<super::linear::Written>,
    dirty: bool,
    /// GPU address of the last uploaded image.
    pub bound: u64,
    /// Private template for the current logical draw. Keep the guest image,
    /// its upload and the dirty bit intact for subsequent commands.
    pub(super) draw_image: Option<u64>,
    /// Monotonic generation bumped whenever root signature, table handle, or root VA mutates.
    pub bind_gen: u64,
    /// Cached `RootSignature::hash()` (0 when no root signature is set) for fast cache keying.
    pub rs_hash: u128,
    /// Fast inline cache of 8-byte root parameter values (`param < 64`), avoiding
    /// `Arc<RootSignature>` + `layout().parameters` + byte-slice indirection per slot.
    param_u64_vals: [u64; 64],
    /// Bit `i` is set iff root parameter `i` exists and has `size == 8` within `args.bytes`.
    param_u64_mask: u64,
    /// Bit `i` is set iff root parameter `i < 64` is a `DescriptorTable` (size 8).
    param_table_mask: u64,
    /// Bit `i` is set iff root parameter `i < 64` is a root `Descriptor` (size 8).
    param_desc_mask: u64,
    /// Cached byte offset into `args.bytes` for 8-byte root parameters `i < 64`.
    param_offsets: [u16; 64],
    /// `AW2_FAST_ENC_STATE=1`: skip dirtying `args` when a root parameter write
    /// produces identical TLAB bytes.
    pub(crate) dedup: bool,
}

impl Default for RootState {
    fn default() -> Self {
        Self {
            rs: None,
            args: None,
            written: None,
            dirty: false,
            bound: 0,
            draw_image: None,
            bind_gen: 0,
            rs_hash: 0,
            param_u64_vals: [0; 64],
            param_u64_mask: 0,
            param_table_mask: 0,
            param_desc_mask: 0,
            param_offsets: [0; 64],
            dedup: false,
        }
    }
}

impl RootState {
    pub(super) fn argument_u64(&self, offset: u32) -> Option<u64> {
        let at = offset as usize;
        Some(u64::from_le_bytes(self.args.as_ref()?.bytes.get(at..at + 8)?.try_into().ok()?))
    }

    pub(super) fn argument_image(&self) -> Option<&[u8]> {
        self.args.as_ref().map(|a| a.bytes.as_slice())
    }

    pub(super) fn reset_indirect(
        &mut self,
        patches: &[super::indirect::RootPatch],
    ) -> Result<(), String> {
        // Only modify the template for subsequent commands. The allocator
        // owns the already uploaded image used by the indirect expansion.
        for patch in patches {
            let p = self
                .rs
                .as_ref()
                .and_then(|rs| rs.layout().parameters.get(patch.param as usize))
                .ok_or("indirect reset outside root signature")?;
            match p.kind {
                RootParameterLayoutKind::Constants { .. } => {
                    let zeros = [0; 64];
                    let words = zeros
                        .get(..patch.dwords as usize)
                        .ok_or("indirect reset exceeds root constant limit")?;
                    self.set_constants(patch.param, patch.dest_dword, words)?;
                }
                // Reference groups can patch root addresses. Never leak
                // their old template addresses into subsequent native work.
                RootParameterLayoutKind::Descriptor { .. }
                    if patch.dwords == 2 && patch.dest_dword == 0 =>
                {
                    self.set_descriptor(patch.param, 0)?;
                }
                _ => return Err("indirect reset does not match root parameter".into()),
            }
        }
        Ok(())
    }

    pub(super) fn linear_heap_change(&mut self) {
        if let Some(written) = &mut self.written {
            written.invalidate_tables(self.param_table_mask);
        }
    }

    /// `SetXxxRootSignature`: a different root signature resets all root
    /// arguments; setting the current one again keeps them.
    pub fn set_root_signature(&mut self, rs: Arc<RootSignature>) -> Result<(), String> {
        self.set_root_signature_for(rs, super::native::native_sampler_layout())
    }

    // Private replay builds fresh root states for a particular layout,
    // independently of the process compiler policy.
    pub(super) fn set_root_signature_for(&mut self, rs: Arc<RootSignature>, native: bool) -> Result<(), String> {
        if self.rs.as_ref().is_some_and(|c| Arc::ptr_eq(c, &rs)) {
            return Ok(());
        }
        let mut args = rs.layout().new_argument_buffer();
        if let Some(t) = static_sampler_table_for(&rs, native)? {
            args.set_static_sampler_table(rs.layout(), t);
        }
        let mut mask = 0u64;
        let mut table_mask = 0u64;
        let mut desc_mask = 0u64;
        let mut offsets = [0u16; 64];
        let bytes_len = args.bytes.len();
        for (i, p) in rs.layout().parameters.iter().take(64).enumerate() {
            let off = p.offset as usize;
            if p.size == 8 && off + 8 <= bytes_len {
                let bit = 1u64 << i;
                mask |= bit;
                if off <= u16::MAX as usize {
                    offsets[i] = off as u16;
                    match p.kind {
                        RootParameterLayoutKind::DescriptorTable { .. } => table_mask |= bit,
                        RootParameterLayoutKind::Descriptor { .. } => desc_mask |= bit,
                        _ => {}
                    }
                }
            }
        }
        self.param_u64_vals = [0; 64];
        self.param_u64_mask = mask;
        self.param_table_mask = table_mask;
        self.param_desc_mask = desc_mask;
        self.param_offsets = offsets;
        self.rs_hash = rs.hash();
        self.written = (super::linear::track_bindings() || super::native::enabled())
            .then(|| super::linear::Written::new(rs.layout().parameters.len()));
        self.args = Some(args);
        self.rs = Some(rs);
        self.dirty = true;
        self.bind_gen = self.bind_gen.wrapping_add(1);
        Ok(())
    }

    #[inline]
    pub fn set_table(&mut self, i: u32, gpu_handle: u64) -> Result<(), String> {
        let idx = i as usize;
        if idx < 64 && (self.param_table_mask & (1u64 << idx)) != 0 {
            if let Some(written) = &mut self.written {
                written.mark(idx, 0, 2);
            }
            if self.dedup && self.param_u64_vals[idx] == gpu_handle {
                super::encstats::inc(&super::encstats::c::enc_state_skip);
                return Ok(());
            }
            if let Some(args) = self.args.as_mut() {
                let off = self.param_offsets[idx] as usize;
                args.bytes[off..off + 8].copy_from_slice(&gpu_handle.to_le_bytes());
                self.param_u64_vals[idx] = gpu_handle;
                self.dirty = true;
                self.bind_gen = self.bind_gen.wrapping_add(1);
                return Ok(());
            }
        }
        self.set_table_slow(i, gpu_handle)
    }

    #[cold]
    fn set_table_slow(&mut self, i: u32, gpu_handle: u64) -> Result<(), String> {
        let dedup = self.dedup;
        let (Some(rs), Some(args)) = (self.rs.as_deref(), self.args.as_mut()) else {
            return Err("no root signature set".into());
        };
        let idx = i as usize;
        let Some(p) = rs.layout().parameters.get(idx) else {
            return Err(format!("root parameter {i} out of range ({} parameters)", rs.layout().parameters.len()));
        };
        if !matches!(p.kind, RootParameterLayoutKind::DescriptorTable { .. }) {
            return Err(format!("root parameter {idx} is not a descriptor table"));
        }
        if dedup {
            let off = p.offset as usize;
            if args.bytes.get(off..off + 8) == Some(&gpu_handle.to_le_bytes()) {
                super::encstats::inc(&super::encstats::c::enc_state_skip);
                return Ok(());
            }
        }
        args.set_descriptor_table(rs.layout(), idx, gpu_handle);
        if idx < 64 {
            self.param_u64_vals[idx] = gpu_handle;
        }
        self.dirty = true;
        self.bind_gen = self.bind_gen.wrapping_add(1);
        Ok(())
    }

    #[inline]
    pub fn set_descriptor(&mut self, i: u32, va: u64) -> Result<(), String> {
        let idx = i as usize;
        if idx < 64 && (self.param_desc_mask & (1u64 << idx)) != 0 {
            if let Some(written) = &mut self.written {
                written.mark(idx, 0, 2);
            }
            if self.dedup && self.param_u64_vals[idx] == va {
                super::encstats::inc(&super::encstats::c::enc_state_skip);
                return Ok(());
            }
            if let Some(args) = self.args.as_mut() {
                let off = self.param_offsets[idx] as usize;
                args.bytes[off..off + 8].copy_from_slice(&va.to_le_bytes());
                self.param_u64_vals[idx] = va;
                self.dirty = true;
                self.bind_gen = self.bind_gen.wrapping_add(1);
                return Ok(());
            }
        }
        self.set_descriptor_slow(i, va)
    }

    #[cold]
    fn set_descriptor_slow(&mut self, i: u32, va: u64) -> Result<(), String> {
        let dedup = self.dedup;
        let (Some(rs), Some(args)) = (self.rs.as_deref(), self.args.as_mut()) else {
            return Err("no root signature set".into());
        };
        let idx = i as usize;
        let Some(p) = rs.layout().parameters.get(idx) else {
            return Err(format!("root parameter {i} out of range ({} parameters)", rs.layout().parameters.len()));
        };
        if !matches!(p.kind, RootParameterLayoutKind::Descriptor { .. }) {
            return Err(format!("root parameter {idx} is not a root descriptor"));
        }
        if dedup {
            let off = p.offset as usize;
            if args.bytes.get(off..off + 8) == Some(&va.to_le_bytes()) {
                super::encstats::inc(&super::encstats::c::enc_state_skip);
                return Ok(());
            }
        }
        args.set_root_descriptor(rs.layout(), idx, va);
        if idx < 64 {
            self.param_u64_vals[idx] = va;
        }
        self.dirty = true;
        self.bind_gen = self.bind_gen.wrapping_add(1);
        Ok(())
    }

    pub fn set_constants(&mut self, i: u32, dest: u32, values: &[u32]) -> Result<(), String> {
        let dedup = self.dedup;
        let (Some(rs), Some(args)) = (self.rs.as_deref(), self.args.as_mut()) else {
            return Err("no root signature set".into());
        };
        let idx = i as usize;
        let Some(p) = rs.layout().parameters.get(idx) else {
            return Err(format!("root parameter {i} out of range ({} parameters)", rs.layout().parameters.len()));
        };
        let RootParameterLayoutKind::Constants { num_32bit_values, .. } = p.kind else {
            return Err(format!("root parameter {idx} is not root constants"));
        };
        if dest as usize + values.len() > num_32bit_values as usize {
            return Err(format!("root constants {dest}+{} out of range ({num_32bit_values})", values.len()));
        }
        if values.is_empty() {
            return Ok(());
        }
        if let Some(written) = &mut self.written {
            written.mark(idx, dest, values.len() as u32);
        }
        #[cfg(target_endian = "little")]
        {
            let base = p.offset as usize + (dest as usize) * 4;
            let byte_len = values.len() * 4;
            let src = unsafe { core::slice::from_raw_parts(values.as_ptr() as *const u8, byte_len) };
            if dedup && args.bytes.get(base..base + byte_len) == Some(src) {
                super::encstats::inc(&super::encstats::c::enc_state_skip);
                return Ok(());
            }
            if let Some(dst) = args.bytes.get_mut(base..base + byte_len) {
                dst.copy_from_slice(src);
            } else {
                args.set_constants(rs.layout(), idx, dest, values);
            }
        }
        #[cfg(not(target_endian = "little"))]
        {
            if dedup {
                let base = p.offset as usize + (dest as usize) * 4;
                let unchanged = values.iter().enumerate().all(|(k, v)| {
                    let o = base + k * 4;
                    args.bytes.get(o..o + 4) == Some(&v.to_le_bytes())
                });
                if unchanged {
                    super::encstats::inc(&super::encstats::c::enc_state_skip);
                    return Ok(());
                }
            }
            args.set_constants(rs.layout(), idx, dest, values);
        }
        if idx < 64 && (self.param_u64_mask & (1u64 << idx)) != 0 {
            let off = p.offset as usize;
            if let Some(slice) = args.bytes.get(off..off + 8) {
                self.param_u64_vals[idx] = u64::from_le_bytes(slice.try_into().unwrap());
            }
        }
        self.dirty = true;
        Ok(())
    }

    #[cold]
    fn param_u64_slow(&self, i: usize) -> Option<u64> {
        let (rs, args) = (self.rs.as_deref()?, self.args.as_ref()?);
        let p = rs.layout().parameters.get(i)?;
        if p.size != 8 {
            return None;
        }
        let off = p.offset as usize;
        let b: [u8; 8] = args.bytes.get(off..off + 8)?.try_into().ok()?;
        Some(u64::from_le_bytes(b))
    }

    /// Read the raw 64-bit GPU address / descriptor-table GPU handle stored for
    /// root parameter `i` (returns `None` when no root signature is set or `i`
    /// is out of range / not an 8-byte parameter).
    #[inline(always)]
    pub fn param_u64(&self, i: usize) -> Option<u64> {
        if i < 64 {
            if (self.param_u64_mask & (1u64 << i)) != 0 {
                return Some(self.param_u64_vals[i]);
            }
            return None;
        }
        self.param_u64_slow(i)
    }

    /// Bitmask of root parameters `< 64` that are valid 8-byte parameters.
    #[inline(always)]
    pub fn param_u64_mask(&self) -> u64 {
        self.param_u64_mask
    }

    /// Fast unchecked read of root parameter `i < 64` when `(self.param_u64_mask() & (1 << i)) != 0`.
    #[inline(always)]
    pub fn param_u64_fast(&self, i: usize) -> u64 {
        debug_assert!(i < 64 && (self.param_u64_mask & (1u64 << i)) != 0);
        self.param_u64_vals[i]
    }

    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.draw_image.is_none() && self.dirty
    }

    #[inline]
    pub(super) fn bound_image(&self) -> u64 {
        self.draw_image.unwrap_or(self.bound)
    }

    /// Upload the image if it changed; returns its GPU address.
    #[inline]
    pub fn flush(&mut self, ring: &mut UploadRing) -> Result<u64, String> {
        if let Some(address) = self.draw_image {
            return Ok(address);
        }
        if self.dirty {
            let args = self.args.as_ref().ok_or("no root signature set")?;
            self.bound = ring.upload(&args.bytes, 256)?;
            self.dirty = false;
        }
        Ok(self.bound)
    }

    /// The image must be re-bound (e.g. a new list or allocator).
    pub fn invalidate(&mut self) {
        if self.args.is_some() {
            self.dirty = true;
        }
    }
}

pub type MtlArgumentTable = ProtocolObject<dyn MTL4ArgumentTable>;

/// An argument table covering every IR bind point we use.
pub fn new_argument_table(label: &str) -> Option<Retained<MtlArgumentTable>> {
    let d = super::device()?;
    let desc = MTL4ArgumentTableDescriptor::new();
    desc.setMaxBufferBindCount(31);
    desc.setInitializeBindings(true);
    desc.setSupportAttributeStrides(true);
    desc.setLabel(Some(&objc2_foundation::NSString::from_str(label)));
    d.dev.newArgumentTableWithDescriptor_error(&desc).map_err(|e| log::error!(target: "d3d", "newArgumentTable: {e}")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indirect_reset_preserves_neighbor_words_and_clears_reference_addresses() {
        use crate::metal::{indirect::RootPatch, linear::Written};
        use dxil_metal::{
            RootDescriptor, RootDescriptorKind, RootParameter, RootParameterKind as Param,
            RootSignatureDesc, RootSignatureVersion,
        };
        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            flags: 0,
            parameters: vec![
                RootParameter {
                    visibility: 0,
                    kind: Param::Descriptor(
                        RootDescriptorKind::Srv,
                        RootDescriptor {
                            shader_register: 0,
                            register_space: 0,
                            flags: 0,
                        },
                    ),
                },
                RootParameter {
                    visibility: 0,
                    kind: Param::Constants {
                        shader_register: 0,
                        register_space: 0,
                        num_32bit_values: 4,
                    },
                },
            ],
            static_samplers: vec![],
        });
        let mut root = RootState::default();
        root.dedup = true;
        root.set_root_signature(rs).unwrap();
        root.written = Some(Written::new(2));
        root.set_descriptor(0, 0x1234_5678_9000).unwrap();
        root.set_constants(1, 0, &[7, 9]).unwrap();
        root.reset_indirect(&[
            RootPatch {
                param: 0,
                dest_dword: 0,
                dwords: 2,
                src: Some(0),
            },
            RootPatch {
                param: 1,
                dest_dword: 1,
                dwords: 1,
                src: Some(8),
            },
            RootPatch {
                param: 1,
                dest_dword: 2,
                dwords: 1,
                src: None,
            },
        ])
        .unwrap();
        assert_eq!(root.argument_u64(0), Some(0));
        assert_eq!(root.argument_u64(8), Some(7));
        assert_eq!(root.argument_u64(16), Some(0));
        let written = root.written.unwrap();
        assert!(written.contains(1, 0) && written.contains(1, 1));
        assert!(written.contains(1, 2) && !written.contains(1, 3));
    }

    #[test]
    fn upload_ring_pools_shared_and_private_chunks_and_trims() {
        if crate::metal::device().is_none() {
            return;
        }
        trim_pool();

        // Shared CPU-writable ring: keeps small chunks local, recycles >4 MiB chunks into pool.
        let mut shared = UploadRing::default();
        let va0 = shared.upload(&[0xABu8; 256], 256).expect("shared upload 0");
        assert_ne!(va0, 0);
        // Trigger an oversized chunk (> 4 MiB).
        let big = vec![0xCDu8; (4 << 20) + 4096];
        let va1 = shared.upload(&big, 256).expect("shared upload big");
        assert_ne!(va1, 0);
        assert_eq!(shared.chunks.len(), 2);
        shared.recycle_excess_chunks();
        assert_eq!(shared.chunks.len(), 1);
        assert!(RING_POOL.lock().unwrap().shared.iter().any(|c| !c.private_storage && c.cap >= (4 << 20) + 4096));

        // Private GPU-only scratch ring: cpu_ptr is null, chunks pool separately from shared.
        let mut scratch = UploadRing::new_gpu_scratch();
        let (sva0, sptr0) = scratch.alloc(64, 16).expect("scratch alloc 0");
        assert_ne!(sva0, 0);
        assert!(sptr0.is_null(), "private GPU scratch must not expose a CPU pointer");
        let (sva1, sptr1) = scratch.alloc((4 << 20) + 4096, 256).expect("scratch alloc big");
        assert_ne!(sva1, 0);
        assert!(sptr1.is_null());
        scratch.recycle_excess_chunks();
        assert_eq!(scratch.chunks.len(), 1);
        assert!(RING_POOL.lock().unwrap().private.iter().any(|c| c.private_storage && c.cap >= (4 << 20) + 4096));

        // Re-allocating the same private size reuses the pooled chunk (zero new buffer allocation).
        let pooled_va = RING_POOL
            .lock()
            .unwrap()
            .private
            .iter()
            .find(|c| c.private_storage && c.cap >= (4 << 20) + 4096)
            .map(|c| c.gpu_va)
            .unwrap();
        let (sva2, _) = scratch.alloc((4 << 20) + 4096, 256).expect("scratch reuse big");
        assert_eq!(sva2, pooled_va, "second scratch alloc should reuse pooled private chunk");

        drop(shared);
        drop(scratch);
        assert!(!RING_POOL.lock().unwrap().is_empty());
        trim_pool();
        assert!(RING_POOL.lock().unwrap().is_empty());
    }
}
