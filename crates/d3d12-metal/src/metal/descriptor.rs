//! Descriptor heaps.
//!
//! * CBV/SRV/UAV and sampler heaps hold 24-byte `IRDescriptorTableEntry`s
//!   (the layout `dxil-metal`' converted shaders read). Shader-visible
//!   heaps live in a shared `MTLBuffer` (CPU handle = `contents`, GPU handle
//!   = `gpuAddress`, same index math); non-visible heaps are host memory
//!   that `CopyDescriptors*` memcpy from.
//! * RTV/DSV heaps are host memory holding 32-byte
//!   [`TargetView`](super::cmdlist::TargetView) records.

pub use super::native::{resource_heap, sampler_heap};
use super::resource::MtlBuffer;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;

/// `D3D12_DESCRIPTOR_HEAP_TYPE`.
pub mod heap_kind {
    pub const CBV_SRV_UAV: u32 = 0;
    pub const SAMPLER: u32 = 1;
    pub const RTV: u32 = 2;
    pub const DSV: u32 = 3;
}

/// Bytes per descriptor (`GetDescriptorHandleIncrementSize`).
pub const RESOURCE_DESCRIPTOR_SIZE: u32 = 24;
pub const TARGET_DESCRIPTOR_SIZE: u32 = 32;

pub fn descriptor_size(kind: u32) -> Option<u32> {
    match kind {
        heap_kind::CBV_SRV_UAV | heap_kind::SAMPLER => Some(RESOURCE_DESCRIPTOR_SIZE),
        heap_kind::RTV | heap_kind::DSV => Some(TARGET_DESCRIPTOR_SIZE),
        _ => None,
    }
}

/// `PORT_DESC_HEAP_CACHED` (legacy alias `AW2_DESC_HEAP_CACHED`, default **on**, `=0` disables):
/// allocate shader-visible descriptor heaps with `CPUCacheModeDefaultCache` instead of
/// `CPUCacheModeWriteCombined`. Shared storage is hardware CPU/GPU coherent on Apple silicon
/// either way, and `CPUCacheModeWriteCombined` forces uncached DRAM loads on every CPU
/// descriptor-table read during draw/dispatch exact-barrier resolution.
fn heap_cpu_cached_from_env() -> bool {
    super::env_canonical_or_alias("PORT_DESC_HEAP_CACHED", "AW2_DESC_HEAP_CACHED")
        .is_none_or(|v| super::parse_bool_knob(&v))
}

fn heap_cpu_cached() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(heap_cpu_cached_from_env)
}

enum Storage {
    Host(#[allow(dead_code)] Box<[u64]>),
    Gpu(Retained<MtlBuffer>),
}

pub struct DescriptorHeap {
    pub kind: u32,
    pub count: u32,
    pub shader_visible: bool,
    /// CPU handle of descriptor 0. On raw heaps publish writes with
    /// [`bump_desc_heap_gen`] or [`bump_desc_heap_range`]. On tracked heaps
    /// use the writers in [`resource_heap`] or [`sampler_heap`].
    pub cpu_base: usize,
    /// GPU handle of descriptor 0 (0 when not shader-visible).
    pub gpu_base: u64,
    gpu_bytes: u64,
    storage: Storage,
}
unsafe impl Send for DescriptorHeap {}
unsafe impl Sync for DescriptorHeap {}

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

#[repr(align(128))]
struct AlignedAtomicU64(AtomicU64);

static DESC_HEAP_GEN: AlignedAtomicU64 = AlignedAtomicU64(AtomicU64::new(1));

/// 64 KiB stripe granularity (~2,730 descriptors/stripe) across 64 stripes
/// (4 MiB cycle) for lock-free per-region shader-visible CBV/SRV/UAV
/// descriptor-heap generation tracking using a single `u64` bitmask register.
const DESC_STRIPE_SHIFT: u32 = 16;
const DESC_NUM_STRIPES: usize = 64;
const FAST_SHADERVIS_SLOTS: usize = 32;

static DESC_STRIPES: [AlignedAtomicU64; DESC_NUM_STRIPES] =
    [const { AlignedAtomicU64(AtomicU64::new(1)) }; DESC_NUM_STRIPES];
static DESC_LAYOUT_GEN: AlignedAtomicU64 = AlignedAtomicU64(AtomicU64::new(1));

/// Lock-free seqlock snapshot of live shader-visible `CBV_SRV_UAV` heap CPU ranges
/// (updated only on heap creation/drop under `live_heaps().write()`).
struct ShaderVisRanges {
    seq: AtomicU64,
    count: AtomicUsize,
    lo: [AtomicUsize; FAST_SHADERVIS_SLOTS],
    hi: [AtomicUsize; FAST_SHADERVIS_SLOTS],
}

static SHADERVIS_RANGES: ShaderVisRanges = ShaderVisRanges {
    seq: AtomicU64::new(0),
    count: AtomicUsize::new(0),
    lo: [const { AtomicUsize::new(0) }; FAST_SHADERVIS_SLOTS],
    hi: [const { AtomicUsize::new(0) }; FAST_SHADERVIS_SLOTS],
};

fn sync_shader_vis_ranges(hs: &[LiveHeap]) {
    let s = SHADERVIS_RANGES.seq.load(Ordering::Relaxed);
    SHADERVIS_RANGES.seq.store(s.wrapping_add(1), Ordering::Release);
    let n = hs.len();
    for (k, h) in hs.iter().take(FAST_SHADERVIS_SLOTS).enumerate() {
        SHADERVIS_RANGES.lo[k].store(h.cpu_base, Ordering::Relaxed);
        SHADERVIS_RANGES.hi[k]
            .store(h.cpu_base.saturating_add(h.byte_len as usize), Ordering::Relaxed);
    }
    SHADERVIS_RANGES.count.store(n, Ordering::Relaxed);
    SHADERVIS_RANGES.seq.store(s.wrapping_add(2), Ordering::Release);
}

/// Lock-free check whether `[cpu_addr, cpu_addr + byte_len)` overlaps any live
/// shader-visible `CBV_SRV_UAV` descriptor heap. Returns `true` conservatively if
/// a heap create/drop is concurrently updating the range snapshot.
#[inline]
fn overlaps_shader_visible_cbv_srv_uav(cpu_addr: usize, byte_len: usize) -> bool {
    let end = cpu_addr.saturating_add(byte_len);
    let s1 = SHADERVIS_RANGES.seq.load(Ordering::Acquire);
    if (s1 & 1) != 0 {
        return true;
    }
    let n = SHADERVIS_RANGES.count.load(Ordering::Relaxed);
    if n == 0 {
        std::sync::atomic::fence(Ordering::Acquire);
        return SHADERVIS_RANGES.seq.load(Ordering::Relaxed) != s1;
    }
    if n > FAST_SHADERVIS_SLOTS {
        let hs = live_heaps().read().unwrap();
        return hs.iter().any(|h| {
            let h_end = h.cpu_base.saturating_add(h.byte_len as usize);
            end > h.cpu_base && cpu_addr < h_end
        });
    }
    for k in 0..n {
        let lo = SHADERVIS_RANGES.lo[k].load(Ordering::Relaxed);
        let hi = SHADERVIS_RANGES.hi[k].load(Ordering::Relaxed);
        if end > lo && cpu_addr < hi {
            return true;
        }
    }
    std::sync::atomic::fence(Ordering::Acquire);
    SHADERVIS_RANGES.seq.load(Ordering::Relaxed) != s1
}

#[inline]
pub(crate) fn desc_heap_gen() -> u64 {
    DESC_HEAP_GEN.0.load(Ordering::Acquire)
}

#[inline(always)]
pub(crate) fn desc_layout_gen() -> u64 {
    DESC_LAYOUT_GEN.0.load(Ordering::Acquire)
}

/// 64-bit bitmask of 64 KiB stripes covered by `[cpu_addr, cpu_addr + byte_len)`.
#[inline(always)]
pub(crate) fn cpu_range_stripe_mask(cpu_addr: usize, byte_len: usize) -> u64 {
    if byte_len == 0 {
        return 0;
    }
    let s0 = cpu_addr >> DESC_STRIPE_SHIFT;
    let s1 = cpu_addr.saturating_add(byte_len - 1) >> DESC_STRIPE_SHIFT;
    if s0 == s1 {
        return 1u64 << (s0 & (DESC_NUM_STRIPES - 1));
    }
    let span = s1.saturating_sub(s0) + 1;
    if span >= DESC_NUM_STRIPES {
        return u64::MAX;
    }
    let start = (s0 & (DESC_NUM_STRIPES - 1)) as u32;
    ((1u64 << span) - 1).rotate_left(start)
}

/// Sum of monotonic stripe generation counters for every bit set in `mask` (`Acquire`).
/// Because every stripe counter only increments, the sum matches an earlier snapshot
/// iff every stripe in `mask` is unchanged.
#[inline(always)]
pub(crate) fn desc_stripe_sum(mut mask: u64) -> u64 {
    if mask == 0 {
        return 0;
    }
    if (mask & mask.wrapping_sub(1)) == 0 {
        return DESC_STRIPES[mask.trailing_zeros() as usize]
            .0
            .load(Ordering::Acquire);
    }
    let mut sum = 0u64;
    while mask != 0 {
        let bit = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        sum = sum.wrapping_add(DESC_STRIPES[bit].0.load(Ordering::Relaxed));
    }
    std::sync::atomic::fence(Ordering::Acquire);
    sum
}

/// Publish completed descriptor writes globally (invalidating all cached descriptor
/// table stripes, used by heap create/drop, D3D11/replay callers, and unit tests).
#[inline]
pub fn bump_desc_heap_gen() {
    DESC_LAYOUT_GEN.0.fetch_add(1, Ordering::Release);
    if cfg!(test) || super::cmdlist::opt_cs_bind_intra_safe_env() {
        DESC_HEAP_GEN.0.fetch_add(1, Ordering::Release);
    }
}

/// Publish completed resource or sampler descriptor writes to `[cpu_addr, cpu_addr + byte_len)`.
/// This is a raw overwrite. It erases native write provenance for every
/// touched slot, even if the bytes are unchanged.
///
/// CPU-only staging heaps skip atomic writes completely via [`overlaps_shader_visible_cbv_srv_uav`];
/// writes into a shader-visible `CBV_SRV_UAV` heap bump only the 128-byte-aligned 64 KiB
/// stripe(s) covering the written range.
#[inline]
pub fn bump_desc_heap_range(cpu_addr: usize, byte_len: usize) {
    resource_heap::invalidate(cpu_addr, byte_len);
    #[cfg(target_os = "macos")]
    super::dispatch_snapshot::slots::invalidate(cpu_addr, byte_len);
    publish_desc_heap_range(cpu_addr, byte_len);
}

#[inline(always)]
pub(super) fn publish_global_if_intra_safe() {
    if cfg!(test) || super::cmdlist::opt_cs_bind_intra_safe_env() {
        DESC_HEAP_GEN.0.fetch_add(1, Ordering::Release);
    }
}

/// Publish completed descriptor writes for a range already proven to lie inside
/// a live shader-visible `CBV_SRV_UAV` heap (skipping the `SHADERVIS_RANGES` seqlock).
#[inline(always)]
pub(super) fn publish_shader_visible_range(cpu_addr: usize, byte_len: usize) {
    publish_global_if_intra_safe();
    if cpu_addr == 0 || byte_len == 0 {
        return;
    }
    bump_stripe_range(cpu_addr, byte_len);
}

#[inline(always)]
fn bump_stripe_range(cpu_addr: usize, byte_len: usize) {
    let s0 = cpu_addr >> DESC_STRIPE_SHIFT;
    let s1 = cpu_addr.saturating_add(byte_len - 1) >> DESC_STRIPE_SHIFT;
    if s0 == s1 {
        DESC_STRIPES[s0 & (DESC_NUM_STRIPES - 1)]
            .0
            .fetch_add(1, Ordering::Release);
        return;
    }
    if s1.saturating_sub(s0) >= DESC_NUM_STRIPES {
        DESC_LAYOUT_GEN.0.fetch_add(1, Ordering::Release);
        return;
    }
    for s in s0..=s1 {
        DESC_STRIPES[s & (DESC_NUM_STRIPES - 1)]
            .0
            .fetch_add(1, Ordering::Release);
    }
}

/// Flush accumulated stripe generations once at the end of a `CopyDescriptors` batch.
#[inline]
pub(super) fn flush_desc_stripes(mut mask: u64, all: bool, any_copy: bool) {
    if any_copy {
        publish_global_if_intra_safe();
    }
    if all {
        DESC_LAYOUT_GEN.0.fetch_add(1, Ordering::Release);
        return;
    }
    while mask != 0 {
        let bit = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        DESC_STRIPES[bit].0.fetch_add(1, Ordering::Release);
    }
}

#[inline]
pub(super) fn accum_desc_heap_range(
    cpu_addr: usize,
    byte_len: usize,
    known_visible: Option<bool>,
    mask: &mut u64,
    all: &mut bool,
) {
    if *all || cpu_addr == 0 || byte_len == 0 {
        return;
    }
    let visible = known_visible.unwrap_or_else(|| overlaps_shader_visible_cbv_srv_uav(cpu_addr, byte_len));
    if !visible {
        return;
    }
    let m = cpu_range_stripe_mask(cpu_addr, byte_len);
    if m == u64::MAX {
        *all = true;
    } else {
        *mask |= m;
    }
}

#[inline]
pub(super) fn publish_desc_heap_range(cpu_addr: usize, byte_len: usize) {
    publish_global_if_intra_safe();
    if cpu_addr == 0 || byte_len == 0 || !overlaps_shader_visible_cbv_srv_uav(cpu_addr, byte_len) {
        return;
    }
    bump_stripe_range(cpu_addr, byte_len);
}

#[derive(Clone, Copy)]
struct LiveHeap {
    gpu_base: u64,
    byte_len: u64,
    cpu_base: usize,
}

fn live_heaps() -> &'static RwLock<Vec<LiveHeap>> {
    static H: OnceLock<RwLock<Vec<LiveHeap>>> = OnceLock::new();
    H.get_or_init(|| RwLock::new(Vec::new()))
}

/// Resolve a shader-visible CBV/SRV/UAV heap GPU address to `(gpu_base, byte_len, cpu_base)`.
pub fn resolve_shader_heap(gpu_addr: u64) -> Option<(u64, u64, usize)> {
    if gpu_addr == 0 {
        return None;
    }
    let hs = live_heaps().read().unwrap();
    hs.iter()
        .find(|h| gpu_addr >= h.gpu_base && gpu_addr < h.gpu_base.saturating_add(h.byte_len))
        .map(|h| (h.gpu_base, h.byte_len, h.cpu_base))
}

impl DescriptorHeap {
    pub fn new(kind: u32, count: u32, shader_visible: bool, label: &str) -> Result<DescriptorHeap, String> {
        let size = descriptor_size(kind).ok_or_else(|| format!("descriptor heap type {kind}"))?;
        if shader_visible && !matches!(kind, heap_kind::CBV_SRV_UAV | heap_kind::SAMPLER) {
            return Err("RTV/DSV heaps cannot be shader-visible".into());
        }
        let bytes = (count.max(1) as usize) * size as usize;
        #[cfg(target_os = "macos")]
        super::dispatch_snapshot::slots::init();
        let (storage, cpu_base, gpu_base, gpu_bytes) = if shader_visible {
            let d = super::device().ok_or("no device")?;
            let cache = if heap_cpu_cached() { MTLResourceOptions::CPUCacheModeDefaultCache } else { MTLResourceOptions::CPUCacheModeWriteCombined };
            let opts = MTLResourceOptions::StorageModeShared | cache | MTLResourceOptions::HazardTrackingModeUntracked;
            let b = d.dev.newBufferWithLength_options(bytes, opts).ok_or_else(|| format!("newBuffer({bytes}) for a descriptor heap"))?;
            if !label.is_empty() {
                b.setLabel(Some(&objc2_foundation::NSString::from_str(label)));
            }
            unsafe { std::ptr::write_bytes(b.contents().as_ptr() as *mut u8, 0, bytes) };
            let alloc = b.length() as u64;
            super::device::note_desc_alloc(alloc);
            d.add_resident(ProtocolObject::from_ref(&*b));
            let cpu = b.contents().as_ptr() as usize;
            let gpu = b.gpuAddress();
            super::native::register_heap(&b, kind, count);
            #[cfg(target_os = "macos")]
            super::dispatch_snapshot::record_heap(kind, &b);
            if kind == heap_kind::CBV_SRV_UAV {
                let mut hs = live_heaps().write().unwrap();
                hs.push(LiveHeap { gpu_base: gpu, byte_len: bytes as u64, cpu_base: cpu });
                sync_shader_vis_ranges(&hs);
                drop(hs);
                bump_desc_heap_gen();
            }
            (Storage::Gpu(b), cpu, gpu, alloc)
        } else {
            let mut v = vec![0u64; bytes.div_ceil(8)].into_boxed_slice();
            let cpu = v.as_mut_ptr() as usize;
            (Storage::Host(v), cpu, 0, 0)
        };
        let heap = DescriptorHeap { kind, count, shader_visible, cpu_base, gpu_base, gpu_bytes, storage };
        if shader_visible && super::linear::track_bindings() {
            super::linear::register_heap(&heap);
        }
        Ok(heap)
    }

    pub fn descriptor_size(&self) -> u32 {
        descriptor_size(self.kind).unwrap()
    }

    pub fn buffer(&self) -> Option<&MtlBuffer> {
        match &self.storage {
            Storage::Gpu(b) => Some(b),
            Storage::Host(_) => None,
        }
    }

    // Use storage identity even if a Rust caller changed the public handles.
    pub(super) fn storage_bases(&self) -> (u64, usize) {
        match &self.storage {
            Storage::Gpu(b) => (b.gpuAddress(), b.contents().as_ptr() as usize),
            Storage::Host(v) => (0, v.as_ptr() as usize),
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn forget_capture(&self) {
        if matches!(self.kind, heap_kind::CBV_SRV_UAV | heap_kind::SAMPLER) {
            super::dispatch_snapshot::slots::forget_heap(self.cpu_base, self.count.max(1) as usize);
        }
        if self.shader_visible {
            super::dispatch_snapshot::forget_heap(self.gpu_base);
        }
    }
}

impl Drop for DescriptorHeap {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        self.forget_capture();
        if super::linear::track_bindings() {
            if let Some(buffer) = self.buffer() {
                super::linear::forget_heap(buffer.gpuAddress());
            }
        }
        if self.shader_visible && self.kind == heap_kind::CBV_SRV_UAV {
            let mut hs = live_heaps().write().unwrap();
            hs.retain(|h| !(h.gpu_base == self.gpu_base && h.cpu_base == self.cpu_base));
            sync_shader_vis_ranges(&hs);
            drop(hs);
            bump_desc_heap_gen();
        }
        if self.gpu_bytes != 0 {
            super::device::note_desc_free(self.gpu_bytes);
        }
        let (gpu, cpu) = self.storage_bases();
        let leased = super::native::unregister_heap(gpu, cpu);
        if let (Storage::Gpu(b), Some(d)) = (&self.storage, super::device()) {
            if !leased {
                d.remove_resident(ProtocolObject::from_ref(&**b));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// UAV descriptor metadata tracking for `ClearUnorderedAccessView*`
// ---------------------------------------------------------------------------

#[derive(Default)]
struct UavTrack {
    by_handle: std::collections::HashMap<usize, (usize, Option<[u8; 40]>), std::hash::BuildHasherDefault<super::resource::U64MixHasher>>,
    by_res: std::collections::HashMap<usize, Option<[u8; 40]>, std::hash::BuildHasherDefault<super::resource::U64MixHasher>>,
}

/// CPU descriptor handle -> (resource key, UAV desc) of `CreateUnorderedAccessView`
/// calls: `ClearUnorderedAccessView*` needs the view's format and range,
/// which the Metal descriptor bytes don't carry.
fn uav_descs() -> &'static std::sync::Mutex<UavTrack> {
    static M: OnceLock<std::sync::Mutex<UavTrack>> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// Record the UAV descriptor metadata created at CPU descriptor `handle` for
/// `resource` (`None` for a null descriptor).
pub fn record_uav(handle: usize, resource: Option<&super::resource::Resource>, desc: Option<&[u8; 40]>) {
    if handle == 0 {
        return;
    }
    let res_key = resource.map_or(0, |r| {
        let key = r as *const super::resource::Resource as usize;
        let prev = r.note_uav_tracked_key(key);
        if prev != 0 && prev != key {
            forget_uav_resource(prev);
        }
        key
    });
    let mut m = uav_descs().lock().unwrap();
    m.by_handle.insert(handle, (res_key, desc.copied()));
    if res_key != 0 {
        m.by_res.insert(res_key, desc.copied());
    }
}

/// Remove tracked resource-fallback UAV metadata when a `Resource` is dropped.
pub(crate) fn forget_uav_resource(res_key: usize) {
    if res_key != 0 {
        uav_descs().lock().unwrap().by_res.remove(&res_key);
    }
}

/// The UAV created at CPU handle `cpu` (`(resource_key, desc)`).
pub fn uav_at(cpu: usize) -> Option<(usize, Option<[u8; 40]>)> {
    uav_descs().lock().unwrap().by_handle.get(&cpu).copied()
}

/// Latest UAV desc created for `resource` (fallback if a non-shader-visible CPU
/// handle was overwritten or reused for another resource).
pub fn uav_for_resource(resource: &super::resource::Resource) -> Option<Option<[u8; 40]>> {
    let res_key = resource as *const super::resource::Resource as usize;
    uav_descs().lock().unwrap().by_res.get(&res_key).copied()
}

/// Resolution result for [`resolve_uav_for_clear`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UavClearLookup {
    /// Descriptor resolved cleanly (exact handle match, resource fallback, or
    /// `None` whole-texture clear when no UAV descriptor was tracked).
    Found(Option<[u8; 40]>),
    /// No matching live UAV in a tracked heap, or no legacy buffer view.
    MissingBufferView,
}

/// Resolve the `D3D12_UNORDERED_ACCESS_VIEW_DESC` for `ClearUnorderedAccessView*`
/// at CPU descriptor handle `cpu` targeting `resource`.
pub fn resolve_uav_for_clear(cpu: usize, resource: &super::resource::Resource, what: &str) -> UavClearLookup {
    if let Some(exact) = resource_heap::clear(cpu, resource) {
        return exact;
    }
    let res_key = resource as *const super::resource::Resource as usize;
    let m = uav_descs().lock().unwrap();
    match m.by_handle.get(&cpu).copied() {
        Some((vr, d)) if vr == res_key => UavClearLookup::Found(d),
        Some((vr, _)) => {
            let fallback = m.by_res.get(&res_key).copied().flatten();
            log::warn!(
                target: "d3d",
                "{what}: UAV at {cpu:#x} was created for {vr:#x}, clearing {res_key:#x} with resource's own UAV desc (has_desc={})",
                fallback.is_some()
            );
            UavClearLookup::Found(fallback)
        }
        None => match m.by_res.get(&res_key).copied() {
            Some(d) => UavClearLookup::Found(d),
            None if !resource.desc.is_buffer() => UavClearLookup::Found(None),
            None => UavClearLookup::MissingBufferView,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::resource::Resource;
    use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};

    #[test]
    fn uav_tracking_resolves_handle_fallback_and_drops_cleanly() {
        if super::super::device().is_none() {
            return;
        }
        let bdesc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let tdesc = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 8,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 28,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
        let buf_a = Resource::new_committed_default(&bdesc, &hp, "uav track buf a").unwrap();
        let buf_b = Resource::new_committed_default(&bdesc, &hp, "uav track buf b").unwrap();
        let tex = Resource::new_committed_default(&tdesc, &hp, "uav track tex").unwrap();

        let mut desc_a = [0u8; 40];
        desc_a[0..4].copy_from_slice(&42u32.to_le_bytes());
        desc_a[4..8].copy_from_slice(&1u32.to_le_bytes());
        desc_a[16..20].copy_from_slice(&16u32.to_le_bytes());

        let mut desc_b = [0u8; 40];
        desc_b[0..4].copy_from_slice(&41u32.to_le_bytes());
        desc_b[4..8].copy_from_slice(&1u32.to_le_bytes());
        desc_b[16..20].copy_from_slice(&8u32.to_le_bytes());

        // Missing buffer view traps cleanly, while untracked texture defaults to whole-resource None.
        assert_eq!(resolve_uav_for_clear(0xdead_0001, &buf_a, "test"), UavClearLookup::MissingBufferView);
        assert_eq!(resolve_uav_for_clear(0xdead_0001, &tex, "test"), UavClearLookup::Found(None));

        // Exact handle match.
        let h_a = 0xfeed_1000usize;
        record_uav(h_a, Some(&buf_a), Some(&desc_a));
        assert_eq!(resolve_uav_for_clear(h_a, &buf_a, "test"), UavClearLookup::Found(Some(desc_a)));
        assert_eq!(uav_for_resource(&buf_a), Some(Some(desc_a)));

        // Handle overwritten with buf_b -> clearing buf_a via h_a falls back to buf_a's desc.
        record_uav(h_a, Some(&buf_b), Some(&desc_b));
        assert_eq!(resolve_uav_for_clear(h_a, &buf_b, "test"), UavClearLookup::Found(Some(desc_b)));
        assert_eq!(resolve_uav_for_clear(h_a, &buf_a, "test"), UavClearLookup::Found(Some(desc_a)));

        // Unseen handle still resolves via resource fallback.
        assert_eq!(resolve_uav_for_clear(0xfeed_2000, &buf_a, "test"), UavClearLookup::Found(Some(desc_a)));

        // Dropping buf_a cleans up its resource-fallback entry.
        let buf_a_key = &buf_a as *const Resource as usize;
        drop(buf_a);
        assert!(!uav_descs().lock().unwrap().by_res.contains_key(&buf_a_key));
    }

    #[test]
    fn striped_desc_heap_gen_filters_cpu_only_heaps_and_isolates_64k_stripes() {
        if super::super::device().is_none() {
            return;
        }
        // CPU-only staging heap + shader-visible heap spanning >= 3 distinct 64 KiB stripes.
        let cpu_only = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 64, false, "cpu_only_test").unwrap();
        let sv = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 8192, true, "sv_stripe_test").unwrap();

        let mask0 = cpu_range_stripe_mask(sv.cpu_base, RESOURCE_DESCRIPTOR_SIZE as usize);
        let addr_far = sv.cpu_base + 2 * (1usize << DESC_STRIPE_SHIFT);
        let mask_far = cpu_range_stripe_mask(addr_far, RESOURCE_DESCRIPTOR_SIZE as usize);
        assert_ne!(mask0, 0);
        assert_ne!(mask_far, 0);
        assert_eq!(mask0 & mask_far, 0, "offsets 128 KiB apart must map to distinct 64 KiB stripes");

        let layout0 = desc_layout_gen();
        let sum0 = desc_stripe_sum(mask0);
        let sum_far = desc_stripe_sum(mask_far);

        // Writes into a CPU-only staging heap must NOT bump layout gen or any shader-visible stripe.
        bump_desc_heap_range(cpu_only.cpu_base, RESOURCE_DESCRIPTOR_SIZE as usize);
        assert_eq!(desc_layout_gen(), layout0);
        assert_eq!(desc_stripe_sum(mask0), sum0);
        assert_eq!(desc_stripe_sum(mask_far), sum_far);

        // Write into far stripe (+128 KiB) must bump ONLY `mask_far`, leaving `mask0` untouched.
        bump_desc_heap_range(addr_far, RESOURCE_DESCRIPTOR_SIZE as usize);
        assert_eq!(desc_layout_gen(), layout0);
        assert_eq!(desc_stripe_sum(mask0), sum0);
        assert_ne!(desc_stripe_sum(mask_far), sum_far);

        // Write into stripe 0 must bump `mask0`.
        bump_desc_heap_range(sv.cpu_base, RESOURCE_DESCRIPTOR_SIZE as usize);
        assert_ne!(desc_stripe_sum(mask0), sum0);

        // Global bump and shader-visible heap drop must bump `desc_layout_gen`.
        bump_desc_heap_gen();
        let layout1 = desc_layout_gen();
        assert!(layout1 > layout0);
        drop(sv);
        assert!(desc_layout_gen() > layout1);
    }

    #[test]
    fn desc_heap_cached_defaults_on_and_respects_canonical_over_alias() {
        let _lock = super::super::env_test_lock();
        let prev_p = std::env::var_os("PORT_DESC_HEAP_CACHED");
        let prev_a = std::env::var_os("AW2_DESC_HEAP_CACHED");
        struct Restore(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("PORT_DESC_HEAP_CACHED", v),
                    None => std::env::remove_var("PORT_DESC_HEAP_CACHED"),
                }
                match &self.1 {
                    Some(v) => std::env::set_var("AW2_DESC_HEAP_CACHED", v),
                    None => std::env::remove_var("AW2_DESC_HEAP_CACHED"),
                }
            }
        }
        let _restore = Restore(prev_p, prev_a);

        std::env::remove_var("PORT_DESC_HEAP_CACHED");
        std::env::remove_var("AW2_DESC_HEAP_CACHED");
        assert!(heap_cpu_cached_from_env(), "PORT_DESC_HEAP_CACHED must default ON");

        std::env::set_var("AW2_DESC_HEAP_CACHED", "0");
        assert!(!heap_cpu_cached_from_env());

        std::env::set_var("PORT_DESC_HEAP_CACHED", "1");
        assert!(heap_cpu_cached_from_env(), "canonical PORT_DESC_HEAP_CACHED must override alias");

        std::env::set_var("PORT_DESC_HEAP_CACHED", "0");
        std::env::set_var("AW2_DESC_HEAP_CACHED", "1");
        assert!(!heap_cpu_cached_from_env(), "canonical =0 must override alias =1");
    }
}
