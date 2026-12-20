//! ID3D12Resource backends: `MTLBuffer` (GPU VA = `gpuAddress`) or
//! `MTLTexture`. All allocations join the device residency set.

use crate::format;
use crate::types::*;
use objc2::rc::Retained;
use objc2::Message;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

mod native_views;

static MIN_BUFFER_VA: AtomicU64 = AtomicU64::new(u64::MAX);
static MAX_BUFFER_VA: AtomicU64 = AtomicU64::new(0);

/// Record a D3D12 buffer's GPU virtual address range `[va, va + len)`.
pub fn record_buffer_va(va: u64, len: u64) {
    if va != 0 && len != 0 {
        MIN_BUFFER_VA.fetch_min(va & !3, Ordering::Relaxed);
        MAX_BUFFER_VA.fetch_max(va.saturating_add(len), Ordering::Relaxed);
    }
}

/// Span `[min_va, max_va)` covering all created D3D12 buffers on the device.
pub fn buffer_va_range() -> Option<(u64, u64)> {
    let lo = MIN_BUFFER_VA.load(Ordering::Relaxed);
    let hi = MAX_BUFFER_VA.load(Ordering::Relaxed);
    (lo < hi).then_some((lo, hi))
}

pub type MtlBuffer = ProtocolObject<dyn MTLBuffer>;
pub type MtlTexture = ProtocolObject<dyn MTLTexture>;

#[derive(Clone)]
pub enum Backing {
    Buffer(Retained<MtlBuffer>),
    Texture(Retained<MtlTexture>),
}

/// Key of a cached texture view.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ViewKey {
    pub format: usize,
    pub ty: usize,
    pub mips: (u32, u32),
    pub slices: (u32, u32),
    /// `MTLTextureSwizzle` r,g,b,a packed in bytes (0x05040302 = identity).
    pub swizzle: u32,
    /// Canonical `f32::to_bits()` of Metal 4.1 `MTLTextureViewDescriptor.minLOD`
    /// (`0` when disabled or zero).
    pub min_lod_bits: u32,
}

pub const SWIZZLE_IDENTITY: u32 = 0x0504_0302;

pub(super) fn unpack_swizzle(s: u32) -> MTLTextureSwizzleChannels {
    let c = |i: u32| MTLTextureSwizzle(((s >> (8 * i)) & 0xFF) as u8);
    MTLTextureSwizzleChannels { red: c(0), green: c(1), blue: c(2), alpha: c(3) }
}

/// Creates a Metal 4.1 (`macOS 27` / `iOS 27`) texture view with hardware `minLOD` via
/// `MTLTextureViewDescriptor` + `newTextureViewWithDescriptor:`. Returns `None` on older
/// OSes lacking the class/selectors so callers fall back cleanly to standard texture views.
unsafe fn create_texture_view_with_min_lod(
    tex: &MtlTexture,
    fmt: MTLPixelFormat,
    ty: MTLTextureType,
    levels: objc2_foundation::NSRange,
    slices: objc2_foundation::NSRange,
    swizzle: u32,
    abs_min_lod: f32,
) -> Option<Retained<MtlTexture>> {
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{msg_send, sel};

    let cls = AnyClass::get(c"MTLTextureViewDescriptor")?;
    let has_new_view: Bool =
        msg_send![tex, respondsToSelector: sel!(newTextureViewWithDescriptor:)];
    if !has_new_view.as_bool() {
        return None;
    }
    let desc: Retained<AnyObject> = msg_send![cls, new];
    let has_min_lod: Bool = msg_send![&*desc, respondsToSelector: sel!(setMinLOD:)];
    if !has_min_lod.as_bool() {
        return None;
    }
    let _: () = msg_send![&*desc, setPixelFormat: fmt];
    let _: () = msg_send![&*desc, setTextureType: ty];
    let _: () = msg_send![&*desc, setLevelRange: levels];
    let _: () = msg_send![&*desc, setSliceRange: slices];
    if swizzle != SWIZZLE_IDENTITY {
        let _: () = msg_send![&*desc, setSwizzle: unpack_swizzle(swizzle)];
    }
    let _: () = msg_send![&*desc, setMinLOD: abs_min_lod];
    msg_send![tex, newTextureViewWithDescriptor: &*desc]
}

#[derive(Clone, Copy)]
struct BufRange {
    start: u64,
    end: u64,
    max_end: u64,
    key: usize,
}

/// Half-open GPU virtual address (or `[0, u64::MAX)` whole-resource) sub-range `[lo, hi)`
/// accessed within live `Resource` `r` (`*const Resource as usize`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubRange {
    pub r: usize,
    pub lo: u64,
    pub hi: u64,
}

impl SubRange {
    #[inline]
    pub const fn whole(r: usize) -> Self {
        Self { r, lo: 0, hi: u64::MAX }
    }

    #[inline]
    pub const fn overlaps(self, other: Self) -> bool {
        self.r == other.r && self.lo < other.hi && other.lo < self.hi
    }
}

/// Insert `s` into `spans`, coalescing any overlapping or adjacent ranges on `s.r`
/// so `spans` remains minimal and pairwise-disjoint per resource.
#[inline]
pub fn push_subrange(spans: &mut Vec<SubRange>, mut s: SubRange) {
    if s.lo >= s.hi {
        return;
    }
    let mut i = 0;
    while i < spans.len() {
        let e = spans[i];
        if e.r == s.r && e.lo <= s.hi && s.lo <= e.hi {
            if e.lo <= s.lo && s.hi <= e.hi {
                // Already fully covered by an existing disjoint span: keep hot
                // entries in place and exit immediately.
                return;
            }
            s.lo = s.lo.min(e.lo);
            s.hi = s.hi.max(e.hi);
            spans.swap_remove(i);
        } else {
            i += 1;
        }
    }
    spans.push(s);
}

/// Fast Fibonacci-multiply hasher for integer and compact binary keys.
#[derive(Default)]
pub(crate) struct U64MixHasher(u64);

impl Hasher for U64MixHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(b as u64);
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.write_u64(i as u64);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(i as u64);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        let x = (self.0 ^ i).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = x ^ (x >> 32);
    }
}

/// Per-command-list cache of strictly non-aliasing `[start, end) -> key` buffer ranges,
/// invalidated in O(1) whenever [`ResRegistry::buf_gen`] changes (resource destruction,
/// recreation at the same VA, or overlapping/aliasing placed-buffer insertion).
/// Only populated for buffers mathematically proven disjoint from all neighbors in
/// [`ResRegistry::buffers`].
///
/// Per-entry generation-tagged cache entry (32 bytes = power-of-2 stride so index
/// arithmetic compiles to a single shift and generation bumps require zero memset).
#[derive(Clone, Copy)]
struct BufVaEntry {
    start: u64,
    end: u64,
    key: usize,
    gen: u64,
}

impl BufVaEntry {
    const EMPTY: Self = Self { start: 0, end: 0, key: 0, gen: 0 };
}

#[repr(C)]
pub(crate) struct BufVaCache {
    last: BufVaEntry,
    mru_cursor: usize,
    mru: [BufVaEntry; 8],
    page: [BufVaEntry; 1024],
}

impl BufVaCache {
    pub(crate) const fn new() -> Self {
        Self {
            last: BufVaEntry::EMPTY,
            mru_cursor: 0,
            mru: [BufVaEntry::EMPTY; 8],
            page: [BufVaEntry::EMPTY; 1024],
        }
    }

    pub(crate) fn new_boxed() -> Box<Self> {
        Box::new(Self::new())
    }

    #[inline(always)]
    fn page_slot(va: u64) -> usize {
        // 16 KiB Apple Silicon page granularity (4x wider coverage per slot than 4 KiB
        // while keeping O(1) direct-mapped lookup before any victim scan).
        (((va >> 14) ^ (va >> 24)) as usize) & 1023
    }

    #[inline(always)]
    fn insert_mru(&mut self, buf_gen: u64, entry: BufVaEntry) {
        for e in &self.mru {
            if e.gen == buf_gen && e.key == entry.key && e.start == entry.start && e.end == entry.end {
                return;
            }
        }
        self.mru[self.mru_cursor & 7] = entry;
        self.mru_cursor = self.mru_cursor.wrapping_add(1);
    }

    #[cold]
    #[inline(never)]
    fn lookup_mru(&mut self, buf_gen: u64, va: u64, slot: usize) -> Option<(u64, u64, usize)> {
        // 4-entry victim/mega-buffer fallback only on page miss; promote hit into
        // `page[slot]` and preserve the displaced victim so buffers sharing a 16 KiB
        // page never permanently evict each other and thrash `ResRegistry`.
        let mut found = None;
        for (idx, e) in self.mru.iter().enumerate() {
            if e.gen == buf_gen && va >= e.start && va < e.end {
                found = Some((idx, *e));
                break;
            }
        }
        let (idx, hit) = found?;
        let prev = self.page[slot];
        self.last = hit;
        self.page[slot] = hit;
        if prev.gen == buf_gen && prev.key != hit.key {
            if hit.end.saturating_sub(hit.start) < (1 << 16)
                && !self.mru.iter().any(|e| {
                    e.gen == buf_gen
                        && e.key == prev.key
                        && e.start == prev.start
                        && e.end == prev.end
                })
            {
                self.mru[idx] = prev;
            } else {
                self.insert_mru(buf_gen, prev);
            }
        }
        Some((hit.start, hit.end, hit.key))
    }

    #[inline(always)]
    pub(crate) fn lookup(&mut self, buf_gen: u64, va: u64) -> Option<(u64, u64, usize)> {
        if buf_gen == 0 {
            return None;
        }
        // Fast 1-entry MRU front check for consecutive slots into the same buffer.
        let l = self.last;
        if l.gen == buf_gen && va >= l.start && va < l.end {
            return Some((l.start, l.end, l.key));
        }
        // O(1) direct-mapped 16 KiB page table FIRST (single array load, zero loops).
        let slot = Self::page_slot(va);
        let p = self.page[slot];
        if p.gen == buf_gen && va >= p.start && va < p.end {
            self.last = p;
            return Some((p.start, p.end, p.key));
        }
        self.lookup_mru(buf_gen, va, slot)
    }

    #[inline(always)]
    fn insert(&mut self, buf_gen: u64, va: u64, start: u64, end: u64, key: usize) {
        if buf_gen == 0 {
            return;
        }
        let entry = BufVaEntry { start, end, key, gen: buf_gen };
        self.last = entry;
        let slot = Self::page_slot(va);
        let prev = self.page[slot];
        self.page[slot] = entry;
        if prev.gen == buf_gen && prev.key != key {
            self.insert_mru(buf_gen, prev);
        }
        // Keep >= 64 KiB multi-page buffers (upload rings, VBs/IBs) resident in the
        // 4-entry fallback so brand-new 16 KiB pages resolve lock-free on first touch.
        if end.saturating_sub(start) >= (1 << 16) {
            self.insert_mru(buf_gen, entry);
        }
    }
}

/// Per-command-list direct-mapped cache of `MTLResourceID -> Resource key`,
/// invalidated in O(1) whenever [`ResRegistry::tex_gen`] changes.
#[derive(Clone, Copy)]
struct TexIdEntry {
    id: u64,
    key: usize,
    gen: u64,
}

impl TexIdEntry {
    const EMPTY: Self = Self { id: 0, key: 0, gen: 0 };
}

#[repr(C)]
pub(crate) struct TexIdCache {
    last: TexIdEntry,
    slots: [TexIdEntry; 2048],
}

impl TexIdCache {
    pub(crate) const fn new() -> Self {
        Self { last: TexIdEntry::EMPTY, slots: [TexIdEntry::EMPTY; 2048] }
    }

    pub(crate) fn new_boxed() -> Box<Self> {
        Box::new(Self::new())
    }

    #[inline(always)]
    fn slot(id: u64) -> usize {
        (id.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 53) as usize
    }

    #[inline(always)]
    pub(crate) fn lookup(&mut self, tex_gen: u64, id: u64) -> Option<usize> {
        if tex_gen == 0 || id == 0 {
            return None;
        }
        let l = self.last;
        if l.gen == tex_gen && l.id == id {
            return Some(l.key);
        }
        let s = self.slots[Self::slot(id)];
        if s.gen == tex_gen && s.id == id {
            self.last = s;
            return Some(s.key);
        }
        None
    }

    #[inline(always)]
    pub(crate) fn insert(&mut self, tex_gen: u64, id: u64, key: usize) {
        if tex_gen == 0 || id == 0 {
            return;
        }
        let entry = TexIdEntry { id, key, gen: tex_gen };
        self.last = entry;
        self.slots[Self::slot(id)] = entry;
    }
}

/// Live resource registry mapping buffer GPU virtual address ranges and
/// `MTLTexture` `gpuResourceID`s back to `&Resource as *const Resource as usize`.
#[derive(Default)]
pub struct ResRegistry {
    buffers: Vec<BufRange>,
    tex_ids: HashMap<u64, usize, BuildHasherDefault<U64MixHasher>>,
    // Only populated for the linear experiment. Never dereference a registry identity.
    linear: HashMap<usize, LinearBacking, BuildHasherDefault<U64MixHasher>>,
    /// Globally unique generation stamped on every `buffers` mutation (0 = empty/unmodified).
    buf_gen: u64,
    /// Globally unique generation stamped on every `tex_ids` mutation (0 = empty/unmodified).
    tex_gen: u64,
}

struct LinearBacking {
    flags: u32,
    // Only the complete committed 2D texture qualifies. Its default
    // view may also have an exact copy in a native publication slot.
    texture: Option<u64>,
    published: Option<u64>,
}

static RES_REGISTRY_GEN: AtomicU64 = AtomicU64::new(1);
static RES_BUF_GEN: AtomicU64 = AtomicU64::new(1);
static RES_TEX_GEN: AtomicU64 = AtomicU64::new(1);

#[inline]
pub fn res_registry_gen() -> u64 {
    RES_REGISTRY_GEN.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn res_buf_gen() -> u64 {
    RES_BUF_GEN.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn res_tex_gen() -> u64 {
    RES_TEX_GEN.load(Ordering::Acquire)
}

#[inline]
fn bump_res_registry_gen() -> u64 {
    RES_REGISTRY_GEN.fetch_add(1, Ordering::Release).wrapping_add(1)
}

#[inline]
fn bump_res_buf_gen() -> u64 {
    RES_BUF_GEN.fetch_add(1, Ordering::Release).wrapping_add(1)
}

#[inline]
fn bump_res_tex_gen() -> u64 {
    RES_TEX_GEN.fetch_add(1, Ordering::Release).wrapping_add(1)
}

impl ResRegistry {
    pub(super) fn linear_buffer(&self, va: u64, writable: bool) -> Option<(usize, u64)> {
        let i = self.buffers.partition_point(|b| b.start <= va).checked_sub(1)?;
        let b = &self.buffers[i];
        let flags = self.linear.get(&b.key)?.flags;
        (va < b.end && self.is_strictly_disjoint(i) && linear_access(flags, writable))
            .then(|| (b.key, b.end - va))
    }

    pub(super) fn linear_texture(&self, id: u64, writable: bool) -> Option<usize> {
        let key = self.lookup_texture_id(id)?;
        let l = self.linear.get(&key)?;
        ((l.texture == Some(id) || l.published == Some(id)) && linear_access(l.flags, writable)).then_some(key)
    }

    #[inline(always)]
    pub(crate) fn buf_gen(&self) -> u64 {
        self.buf_gen
    }

    fn recompute_max_end(&mut self, from: usize) {
        let mut cur = if from > 0 { self.buffers[from - 1].max_end } else { 0 };
        for b in &mut self.buffers[from..] {
            cur = cur.max(b.end);
            b.max_end = cur;
        }
    }

    pub(crate) fn insert_buffer(&mut self, start: u64, end: u64, key: usize) {
        if start == 0 || end <= start {
            return;
        }
        let idx = self.buffers.partition_point(|b| (b.start, b.end, b.key) < (start, end, key));
        if self.buffers.get(idx).is_some_and(|b| b.start == start && b.end == end && b.key == key) {
            return;
        }
        self.buffers.insert(idx, BufRange { start, end, max_end: end, key });
        self.recompute_max_end(idx);
        self.buf_gen = bump_res_buf_gen();
        bump_res_registry_gen();
    }

    fn remove_buffer(&mut self, start: u64, key: usize) {
        if start == 0 {
            return;
        }
        let first = self.buffers.partition_point(|b| b.start < start);
        for i in first..self.buffers.len() {
            if self.buffers[i].start != start {
                break;
            }
            if self.buffers[i].key == key {
                self.buffers.remove(i);
                self.recompute_max_end(i);
                self.buf_gen = bump_res_buf_gen();
                bump_res_registry_gen();
                break;
            }
        }
    }

    #[inline(always)]
    fn is_strictly_disjoint(&self, i: usize) -> bool {
        let b = &self.buffers[i];
        let prev_ok = i == 0 || self.buffers[i - 1].max_end <= b.start;
        let next_ok = i + 1 == self.buffers.len() || self.buffers[i + 1].start >= b.end;
        prev_ok && next_ok
    }

    #[inline]
    pub(crate) fn insert_tex_id(&mut self, id: u64, key: usize) {
        if self.tex_ids.insert(id, key) != Some(key) {
            self.tex_gen = bump_res_tex_gen();
            bump_res_registry_gen();
        }
    }

    #[inline]
    fn remove_tex_id(&mut self, id: u64) {
        if self.tex_ids.remove(&id).is_some() {
            self.tex_gen = bump_res_tex_gen();
            bump_res_registry_gen();
        }
    }

    /// Push all live buffer resource keys whose `[gpu_va, gpu_va + width)`
    /// contains `va`. Returns `true` if at least one live buffer matched.
    #[inline]
    pub fn push_buffer_va(&self, va: u64, out: &mut Vec<usize>) -> bool {
        let idx = self.buffers.partition_point(|b| b.start <= va);
        let mut match_count = 0usize;
        let mut i = idx;
        while i > 0 {
            i -= 1;
            let b = &self.buffers[i];
            if b.max_end <= va {
                break;
            }
            if va < b.end {
                match_count += 1;
                if out.last() != Some(&b.key) && !out.contains(&b.key) {
                    out.push(b.key);
                }
            }
        }
        match_count != 0
    }

    #[inline]
    pub(crate) fn push_buffer_va_cached(&self, cache: &mut BufVaCache, va: u64, out: &mut Vec<usize>) -> bool {
        let bg = self.buf_gen;
        if let Some((_, _, key)) = cache.lookup(bg, va) {
            if out.last() != Some(&key) && !out.contains(&key) {
                out.push(key);
            }
            return true;
        }
        let idx = self.buffers.partition_point(|b| b.start <= va);
        let mut match_count = 0usize;
        let mut last_idx = 0usize;
        let mut i = idx;
        while i > 0 {
            i -= 1;
            let b = &self.buffers[i];
            if b.max_end <= va {
                break;
            }
            if va < b.end {
                match_count += 1;
                last_idx = i;
                if out.last() != Some(&b.key) && !out.contains(&b.key) {
                    out.push(b.key);
                }
            }
        }
        if match_count == 1 && bg != 0 && self.is_strictly_disjoint(last_idx) {
            let b = &self.buffers[last_idx];
            cache.insert(bg, va, b.start, b.end, b.key);
        }
        match_count != 0
    }

    /// Resolve a buffer binding at `va` (`byte_len == 0` when unbounded / root VA,
    /// otherwise `IRDescriptorTableEntry` view byte size) into both deduplicated
    /// resource keys (`out`) and coalesced `[lo, hi)` GPU-VA sub-ranges (`spans`),
    /// accounting for any aliasing placed buffers overlapping the accessed span.
    #[inline]
    pub fn push_buffer_span(
        &self,
        va: u64,
        byte_len: u64,
        out: &mut Vec<usize>,
        spans: &mut Vec<SubRange>,
    ) -> bool {
        self.push_buffer_span_inner(None, va, byte_len, out, spans)
    }

    #[inline]
    pub(crate) fn push_buffer_span_cached(
        &self,
        cache: &mut BufVaCache,
        va: u64,
        byte_len: u64,
        out: &mut Vec<usize>,
        spans: &mut Vec<SubRange>,
    ) -> bool {
        let bg = self.buf_gen;
        if let Some((start, end, key)) = cache.lookup(bg, va) {
            let hi = if byte_len == 0 || (end - start) > u32::MAX as u64 {
                end
            } else {
                va.saturating_add(byte_len).min(end)
            };
            if out.last() != Some(&key) && !out.contains(&key) {
                out.push(key);
            }
            push_subrange(spans, SubRange { r: key, lo: va, hi });
            return true;
        }
        self.push_buffer_span_inner(Some(cache), va, byte_len, out, spans)
    }

    #[inline]
    fn push_buffer_span_inner(
        &self,
        cache: Option<&mut BufVaCache>,
        va: u64,
        byte_len: u64,
        out: &mut Vec<usize>,
        spans: &mut Vec<SubRange>,
    ) -> bool {
        let bg = self.buf_gen;
        let idx = self.buffers.partition_point(|b| b.start <= va);
        let mut eff_hi = 0u64;
        let mut match_count = 0usize;
        let mut single_idx = 0usize;
        let mut single = (0usize, 0u64, 0u64);
        let mut i = idx;
        while i > 0 {
            i -= 1;
            let b = &self.buffers[i];
            if b.max_end <= va {
                break;
            }
            if va < b.end {
                match_count += 1;
                single_idx = i;
                single = (b.key, b.start, b.end);
                let hi = if byte_len == 0 || (b.end - b.start) > u32::MAX as u64 {
                    b.end
                } else {
                    va.saturating_add(byte_len).min(b.end)
                };
                eff_hi = eff_hi.max(hi);
            }
        }
        if match_count == 0 {
            return false;
        }
        if match_count == 1 && self.buffers.get(idx).is_none_or(|next| next.start >= eff_hi) {
            let (key, start, end) = single;
            if let Some(c) = cache {
                if bg != 0 && self.is_strictly_disjoint(single_idx) {
                    c.insert(bg, va, start, end, key);
                }
            }
            if out.last() != Some(&key) && !out.contains(&key) {
                out.push(key);
            }
            push_subrange(
                spans,
                SubRange {
                    r: key,
                    lo: va.max(start),
                    hi: eff_hi.min(end),
                },
            );
            return true;
        }
        let end_idx = self.buffers.partition_point(|b| b.start < eff_hi);
        let mut j = end_idx;
        while j > 0 {
            j -= 1;
            let b = &self.buffers[j];
            if b.max_end <= va {
                break;
            }
            if va < b.end && b.start < eff_hi {
                if out.last() != Some(&b.key) && !out.contains(&b.key) {
                    out.push(b.key);
                }
                push_subrange(
                    spans,
                    SubRange {
                        r: b.key,
                        lo: va.max(b.start),
                        hi: eff_hi.min(b.end),
                    },
                );
            }
        }
        true
    }

    /// Resolve a texture view's `gpuResourceID._impl` to its owning resource key.
    #[inline]
    pub fn lookup_texture_id(&self, id: u64) -> Option<usize> {
        self.tex_ids.get(&id).copied()
    }

    /// Resolve a texture view's `gpuResourceID._impl` using a per-command-list [`TexIdCache`].
    #[inline]
    pub(crate) fn lookup_texture_id_cached(&self, cache: &mut TexIdCache, id: u64) -> Option<usize> {
        let tg = self.tex_gen;
        if let Some(rk) = cache.lookup(tg, id) {
            return Some(rk);
        }
        let rk = self.tex_ids.get(&id).copied()?;
        cache.insert(tg, id, rk);
        Some(rk)
    }
}

fn linear_access(flags: u32, writable: bool) -> bool {
    if writable {
        flags & resource_flags::ALLOW_UNORDERED_ACCESS != 0
    } else {
        flags & resource_flags::DENY_SHADER_RESOURCE == 0
    }
}

fn res_registry() -> &'static std::sync::RwLock<ResRegistry> {
    static R: std::sync::OnceLock<std::sync::RwLock<ResRegistry>> = std::sync::OnceLock::new();
    R.get_or_init(|| std::sync::RwLock::new(ResRegistry::default()))
}

#[inline]
pub fn with_resource_registry<R>(f: impl FnOnce(&ResRegistry) -> R) -> R {
    let g = res_registry().read().unwrap();
    f(&g)
}

#[inline]
pub(super) fn mtl_tex_id(t: &MtlTexture) -> u64 {
    unsafe { std::mem::transmute::<MTLResourceID, u64>(t.gpuResourceID()) }
}

/// Maximum texel count of a Metal `MTLTextureTypeTextureBuffer` on Apple Silicon
/// (Metal Feature Set Tables: 256M texels = `2^28`).
///
/// Direct3D 12 guarantees `D3D12_REQ_BUFFER_RESOURCE_TEXEL_COUNT_2_TO_EXP = 27`
/// (`2^27 = 134,217,728`), so Apple Silicon already covers 2x the D3D12 spec minimum,
/// while passing `width > MAX_TEXTURE_BUFFER_WIDTH` hard-aborts inside
/// `-[MTLTextureDescriptorInternal validateWithDevice:]`.
pub const MAX_TEXTURE_BUFFER_WIDTH: u64 = 1 << 28;

/// True when `fmt` is accepted by Apple Silicon Metal 4 for `MTLTextureTypeTextureBuffer`
/// with the requested write access (including under `MTL_DEBUG_LAYER=1`).
pub fn is_texture_buffer_format_supported(dev: &super::Device, fmt: MTLPixelFormat, writable: bool) -> bool {
    use MTLPixelFormat as P;
    match fmt {
        // Standard 1/2/4-channel linear integer, normalized, and float formats:
        // supported for both read-only and read-write texture buffers on Apple Silicon.
        P::A8Unorm
        | P::R8Unorm
        | P::R8Snorm
        | P::R8Uint
        | P::R8Sint
        | P::R16Unorm
        | P::R16Snorm
        | P::R16Uint
        | P::R16Sint
        | P::R16Float
        | P::RG8Unorm
        | P::RG8Snorm
        | P::RG8Uint
        | P::RG8Sint
        | P::R32Uint
        | P::R32Sint
        | P::R32Float
        | P::RG16Unorm
        | P::RG16Snorm
        | P::RG16Uint
        | P::RG16Sint
        | P::RG16Float
        | P::RGBA8Unorm
        | P::RGBA8Snorm
        | P::RGBA8Uint
        | P::RGBA8Sint
        | P::RGB10A2Unorm
        | P::RGB10A2Uint
        | P::RG11B10Float
        | P::RG32Uint
        | P::RG32Sint
        | P::RG32Float
        | P::RGBA16Unorm
        | P::RGBA16Snorm
        | P::RGBA16Uint
        | P::RGBA16Sint
        | P::RGBA16Float
        | P::RGBA32Uint
        | P::RGBA32Sint
        | P::RGBA32Float => true,
        // BGRA8Unorm texture buffers are read-only in Metal (shader write fails validation).
        P::BGRA8Unorm => !writable,
        // Metal 4.1 (Apple10+): read-only 3-channel RGB32 texture buffers.
        P(120) | P(121) | P(122) => !writable && dev.supports_rgb32_texture_buffer(),
        // Compressed (BC*), depth/stencil, sRGB, packed 16-bit RGB565/BGR5A1, RGB9E5Float,
        // and Invalid cannot be used with MTLTextureTypeTextureBuffer.
        _ => false,
    }
}

/// Key of a cached texture-buffer view of a buffer.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BufferViewKey {
    pub format: usize,
    pub offset: u64,
    pub elements: u64,
    pub writable: bool,
    pub swizzle: u32,
}

/// 16-bit DXIL `@dx.op.annotateHandle` / D3D12 resource handle-kind bitmask (`g50_A`).
pub const HK_TEX1D_FLT: u32 = 1 << 0;
pub const HK_TEX1D_INT: u32 = 1 << 1;
pub const HK_TEX2D_FLT: u32 = 1 << 2;
pub const HK_TEX2D_INT: u32 = 1 << 3;
pub const HK_TEX2DMS_FLT: u32 = 1 << 4;
pub const HK_TEX2DMS_INT: u32 = 1 << 5;
pub const HK_TEX3D_FLT: u32 = 1 << 6;
pub const HK_TEX3D_INT: u32 = 1 << 7;
pub const HK_TEXCUBE_FLT: u32 = 1 << 8;
pub const HK_TEXCUBE_INT: u32 = 1 << 9;
pub const HK_FEEDBACK_TEX: u32 = 1 << 10;
pub const HK_TYPED_BUF: u32 = 1 << 11;
pub const HK_RAW_BUF: u32 = 1 << 12;
pub const HK_STRUCT_BUF: u32 = 1 << 13;
pub const HK_RAW_STRUCT_BUF: u32 = HK_RAW_BUF | HK_STRUCT_BUF;
pub const HK_ACCEL_STRUCT: u32 = 1 << 14;
pub const HK_CBV_BUF: u32 = 1 << 15;

pub const HK_ALL_TEX: u32 = (1 << 11) - 1;
pub const HK_ALL_SRV_UAV_BUF: u32 = HK_TYPED_BUF | HK_RAW_BUF | HK_STRUCT_BUF | HK_ACCEL_STRUCT;
pub const HK_ALL_BUF: u32 = HK_ALL_SRV_UAV_BUF | HK_CBV_BUF;
pub const HK_ALL: u32 = (1 << 16) - 1;

static ANY_PLACED_ALIAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True if any two `CreatePlacedResource` allocations on the same `MTLHeap` have ever overlapped
/// in `[offset, offset + alloc_len)` (either concurrently live or within 2 submit epochs of drop).
#[inline]
pub fn any_placed_alias() -> bool {
    ANY_PLACED_ALIAS.load(Ordering::Relaxed)
}

#[cfg(test)]
#[inline]
pub(crate) fn swap_any_placed_alias_for_test(v: bool) -> bool {
    ANY_PLACED_ALIAS.swap(v, Ordering::Relaxed)
}

#[inline]
pub fn format_flt_int(dxgi: u32) -> (bool, bool) {
    match format::info(dxgi).num {
        format::Num::Float
        | format::Num::Unorm
        | format::Num::Snorm
        | format::Num::Srgb
        | format::Num::Depth => (true, false),
        format::Num::Uint | format::Num::Sint | format::Num::Stencil => (false, true),
        format::Num::Typeless | format::Num::DepthStencil | format::Num::Video => (true, true),
    }
}

pub fn desc_handle_kind_mask(desc: &ResourceDesc) -> u32 {
    if desc.is_buffer() {
        let mut m = HK_RAW_BUF | HK_STRUCT_BUF | HK_CBV_BUF;
        if (desc.Flags & resource_flags::ALLOW_UNORDERED_ACCESS) != 0 {
            m |= HK_ACCEL_STRUCT;
        }
        return m;
    }
    if desc.Format == 189 || desc.Format == 190 {
        return HK_FEEDBACK_TEX;
    }
    let (has_flt, has_int) = format_flt_int(desc.Format);
    let pick = |flt: u32, int: u32| -> u32 {
        (if has_flt { flt } else { 0 }) | (if has_int { int } else { 0 })
    };
    match desc.Dimension {
        dim::TEXTURE1D => pick(HK_TEX1D_FLT, HK_TEX1D_INT),
        dim::TEXTURE2D if desc.SampleCount > 1 => pick(HK_TEX2DMS_FLT, HK_TEX2DMS_INT),
        dim::TEXTURE2D => {
            let mut m = pick(HK_TEX2D_FLT, HK_TEX2D_INT);
            if desc.array_size() >= 6 {
                m |= pick(HK_TEXCUBE_FLT, HK_TEXCUBE_INT);
            }
            m
        }
        dim::TEXTURE3D => pick(HK_TEX3D_FLT, HK_TEX3D_INT),
        _ => HK_ALL_TEX,
    }
}

pub fn view_tex_handle_kind_mask(view_dxgi: u32, res_dxgi: u32, ty: MTLTextureType) -> u32 {
    let eff_dxgi = if view_dxgi == 0 { res_dxgi } else { view_dxgi };
    if eff_dxgi == 189 || eff_dxgi == 190 {
        return HK_FEEDBACK_TEX;
    }
    let (has_flt, has_int) = format_flt_int(eff_dxgi);
    let pick = |flt: u32, int: u32| -> u32 {
        (if has_flt { flt } else { 0 }) | (if has_int { int } else { 0 })
    };
    match ty {
        MTLTextureType::Type1D | MTLTextureType::Type1DArray => pick(HK_TEX1D_FLT, HK_TEX1D_INT),
        MTLTextureType::Type2D | MTLTextureType::Type2DArray => pick(HK_TEX2D_FLT, HK_TEX2D_INT),
        MTLTextureType::Type2DMultisample | MTLTextureType::Type2DMultisampleArray => {
            pick(HK_TEX2DMS_FLT, HK_TEX2DMS_INT)
        }
        MTLTextureType::Type3D => pick(HK_TEX3D_FLT, HK_TEX3D_INT),
        MTLTextureType::TypeCube | MTLTextureType::TypeCubeArray => {
            pick(HK_TEXCUBE_FLT, HK_TEXCUBE_INT)
        }
        _ => HK_ALL_TEX,
    }
}

/// Widens a handle-kind mask across families that can share an underlying D3D12 resource without
/// naming the resource in an unnamed `Barrier::Uav(0)` (e.g. typeless `FLT`/`INT` views, cube vs
/// 2D array views, or raw/structured/typed views of the same buffer).
#[inline]
pub const fn widen_uav0_alias_families(mut m: u32) -> u32 {
    if (m & HK_ALL_SRV_UAV_BUF) != 0 {
        m |= HK_ALL_SRV_UAV_BUF;
    }
    const TEX2D_FAMILY: u32 =
        HK_TEX2D_FLT | HK_TEX2D_INT | HK_TEXCUBE_FLT | HK_TEXCUBE_INT | HK_FEEDBACK_TEX;
    if (m & TEX2D_FAMILY) != 0 {
        m |= TEX2D_FAMILY;
    }
    if (m & (HK_TEX1D_FLT | HK_TEX1D_INT)) != 0 {
        m |= HK_TEX1D_FLT | HK_TEX1D_INT;
    }
    if (m & (HK_TEX2DMS_FLT | HK_TEX2DMS_INT)) != 0 {
        m |= HK_TEX2DMS_FLT | HK_TEX2DMS_INT;
    }
    if (m & (HK_TEX3D_FLT | HK_TEX3D_INT)) != 0 {
        m |= HK_TEX3D_FLT | HK_TEX3D_INT;
    }
    m
}

/// `Resource::ts_rb_flags` bit: at least one deferred CPU `resolveCounterRange`
/// has targeted this `READBACK` buffer.
pub(crate) const TS_RB_CPU_TS_DST: u8 = 1 << 0;
/// `Resource::ts_rb_flags` bit: at least one GPU copy/resolve has targeted this
/// `READBACK` buffer (subsequent staged timestamp resolves stay on the GPU path).
pub(crate) const TS_RB_GPU_WRITTEN: u8 = 1 << 1;

pub struct Resource {
    pub desc: ResourceDesc,
    pub heap: HeapProperties,
    pub backing: Backing,
    /// Buffer GPU virtual address (0 for textures).
    pub gpu_va: u64,
    /// Texture pixel format (Invalid for buffers).
    pub mtl_format: MTLPixelFormat,
    pub(super) native: Option<Box<super::native::Registration>>,
    views: Mutex<HashMap<ViewKey, Retained<MtlTexture>>>,
    // ShaderAtomic is a creation requirement for native counters. Keep it
    // in the private cache key, independent of the snapshot view geometry.
    buffer_views: Mutex<HashMap<(BufferViewKey, bool), Retained<MtlTexture>>>,
    pooled_views: Mutex<HashMap<ViewKey, super::view_pool::PooledView>>,
    pooled_buffer_views: Mutex<HashMap<(BufferViewKey, bool), super::view_pool::PooledView>>,
    cpu_mirror: Mutex<Vec<u8>>,
    registered_key: std::sync::atomic::AtomicUsize,
    uav_tracked_key: std::sync::atomic::AtomicUsize,
    created_epoch: u64,
    view_epoch: std::sync::atomic::AtomicU64,
    gpu_used: std::sync::atomic::AtomicBool,
    pub(crate) ts_rb_flags: std::sync::atomic::AtomicU8,
    base_handle_kinds: u32,
    extra_view_kinds: std::sync::atomic::AtomicU32,
    placed_uid: u64,
    pub(super) placed_span: (u64, u64),
    placed_alias: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Allocated GPU bytes for committed resources (`0` for placed resources, which are tracked by `Heap`).
    committed_bytes: u64,
    /// True when this resource's own `MTLAllocation` was explicitly added to
    /// `Device::residency` and must be removed on `Drop`. Always true for committed
    /// resources and placed attachments. Shader validation also needs placed
    /// shader-only textures here. Otherwise those and placed buffers inherit
    /// residency from the parent `MTLHeap` (`placed_in`).
    explicit_resident: bool,
    /// Heap of a placed resource (kept alive by the resource, as in D3D12;
    /// residency is the heap's).
    pub placed_in: Option<std::sync::Arc<super::heap::Heap>>,
}
unsafe impl Send for Resource {}
unsafe impl Sync for Resource {}

#[derive(Debug)]
pub enum CreateError {
    InvalidArg(String),
    OutOfMemory(String),
    Unsupported(String),
}

pub(crate) fn storage_options(heap: &HeapProperties) -> MTLResourceOptions {
    let base = MTLResourceOptions::HazardTrackingModeUntracked;
    match heap.cpu_access() {
        CpuAccess::None => base | MTLResourceOptions::StorageModePrivate,
        // Shared storage is hardware CPU/GPU coherent on Apple silicon unified memory
        // (matching `descriptor.rs`). Keeping `UPLOAD` heaps cached prevents uncached
        // write-combining drains on guest `stlur` / `dmb ishst` TSO stores and CPU reads.
        CpuAccess::WriteCombine => {
            if super::device().is_some_and(|d| d.unified_memory) {
                base | MTLResourceOptions::StorageModeShared
            } else {
                base | MTLResourceOptions::StorageModeShared | MTLResourceOptions::CPUCacheModeWriteCombined
            }
        }
        CpuAccess::WriteBack => base | MTLResourceOptions::StorageModeShared,
    }
}

/// Metal texture descriptor for a D3D12 texture description.
pub fn texture_descriptor(desc: &ResourceDesc, extra_usage: MTLTextureUsage) -> Result<(Retained<MTLTextureDescriptor>, MTLPixelFormat), CreateError> {
    let flags = desc.Flags;
    let allow_depth = flags & resource_flags::ALLOW_DEPTH_STENCIL != 0;
    let fmt = format::resource_format(desc.Format, allow_depth);
    if fmt == MTLPixelFormat::Invalid {
        return Err(CreateError::Unsupported(format!("no Metal texture format for {}", format::name(desc.Format))));
    }
    let samples = desc.SampleCount.max(1) as usize;
    let arr = desc.array_size() as usize;
    let ty = match (desc.Dimension, arr > 1, samples > 1) {
        (dim::TEXTURE1D, array, _) => {
            if matches!(desc.Format, 94..=96) {
                return Err(CreateError::InvalidArg("BC6H has no D3D 1D texture form".into()));
            }
            if desc.Height != 1 || !(1..=16384).contains(&desc.Width)
                || !(1..=2048).contains(&desc.DepthOrArraySize) || desc.SampleCount != 1 || desc.SampleQuality != 0
                || desc.mip_levels() > 64 - desc.Width.leading_zeros()
            {
                return Err(CreateError::InvalidArg(format!("invalid 1D texture extent or samples {desc:?}")));
            }
            // Both native DXIL and Metal Shader Converter sample a single
            // row of a 2D texture, even for single-mip color resources.
            // Placed size queries and cache-only players need the same shape.
            if array { MTLTextureType::Type2DArray } else { MTLTextureType::Type2D }
        }
        (dim::TEXTURE2D, false, false) => MTLTextureType::Type2D,
        (dim::TEXTURE2D, true, false) => MTLTextureType::Type2DArray,
        (dim::TEXTURE2D, false, true) => MTLTextureType::Type2DMultisample,
        (dim::TEXTURE2D, true, true) => MTLTextureType::Type2DMultisampleArray,
        (dim::TEXTURE3D, _, _) => MTLTextureType::Type3D,
        _ => return Err(CreateError::InvalidArg(format!("texture dimension {}", desc.Dimension))),
    };
    let td = MTLTextureDescriptor::new();
    td.setTextureType(ty);
    td.setPixelFormat(fmt);
    unsafe {
        td.setWidth(desc.Width.max(1) as usize);
        td.setHeight(desc.Height.max(1) as usize);
        td.setDepth(desc.depth() as usize);
        td.setArrayLength(arr);
        td.setMipmapLevelCount(desc.mip_levels() as usize);
        td.setSampleCount(samples);
    }
    td.setStorageMode(MTLStorageMode::Private);
    td.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
    let mut usage = MTLTextureUsage::ShaderRead | extra_usage;
    if flags & (resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_DEPTH_STENCIL) != 0 {
        usage |= MTLTextureUsage::RenderTarget;
    }
    if flags & resource_flags::ALLOW_UNORDERED_ACCESS != 0
        || (flags & resource_flags::ALLOW_RENDER_TARGET != 0
            && desc.Dimension == dim::TEXTURE2D
            && desc.SampleCount <= 1
            && super::gpunan::needs_rt_shader_write(fmt))
    {
        usage |= MTLTextureUsage::ShaderWrite;
    }
    // Only these native UAVs can use the checked Metal texture atomic path.
    // Use the same descriptor for the placement query and the allocation.
    if flags & resource_flags::ALLOW_UNORDERED_ACCESS != 0
        && matches!(ty, MTLTextureType::Type2D | MTLTextureType::Type2DArray | MTLTextureType::Type3D)
        && matches!(fmt, MTLPixelFormat::R32Uint | MTLPixelFormat::R32Sint)
        && super::native::enabled()
        && super::device().is_some_and(|d| d.dev.supportsFamily(MTLGPUFamily::Apple6))
    {
        usage |= MTLTextureUsage::ShaderAtomic;
    }
    let fi = format::info(desc.Format);
    // PixelFormatView can disable lossless compression. Ordinary sRGB
    // casts do not need it. Keep it for depth planes, typeless compressed
    // formats, BC6H signedness views and the native numeric casts below.
    // D3D12 permits either float interpretation of a typed BC6H resource
    // under CastingFullyTypedFormatSupported. Metal checks usage when
    // creating the view, before submission can validate the final binding.
    // Placement sizing and allocation must use this same descriptor.
    let native_pair_cast = matches!(desc.Format, 15 | 33 | 48)
        && flags & resource_flags::ALLOW_UNORDERED_ACCESS != 0
        && matches!(
            (desc.Dimension, ty),
            (dim::TEXTURE2D, MTLTextureType::Type2D) | (dim::TEXTURE3D, MTLTextureType::Type3D)
        )
        && super::native::enabled();
    if allow_depth
        || native_pair_cast
        || fi.has_stencil()
        || fmt == MTLPixelFormat::Depth32Float_Stencil8
        || (fi.block_w > 1 && fi.num == format::Num::Typeless)
        || matches!(desc.Format, 95 | 96)
        || (super::native::r32_render_image(desc) && super::native::enabled()
            && super::device().is_some_and(|d| d.dev.supports32BitFloatFiltering()))
    {
        usage |= MTLTextureUsage::PixelFormatView;
    }
    td.setUsage(usage);
    Ok((td, fmt))
}

/// D3D12 placement alignments.
pub const SMALL_ALIGNMENT: u64 = 4 << 10;
pub const SMALL_MSAA_ALIGNMENT: u64 = 64 << 10;
pub const DEFAULT_ALIGNMENT: u64 = 64 << 10;
pub const MSAA_ALIGNMENT: u64 = 4 << 20;

/// Resolve and validate `desc.Alignment` against D3D12 placement-alignment rules and
/// Metal's actual `heapTextureSizeAndAlignWithDescriptor` / `heapBufferSizeAndAlignWithLength`
/// alignment requirement (`mtl_align`).
///
/// Per D3D12, `GetResourceAllocationInfo` signals that a requested small placement alignment
/// (`D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT` = 4 KiB, or 64 KiB for MSAA) is not supported
/// for a resource by returning `{ SizeInBytes = UINT64_MAX, Alignment = 0 }` (i.e. `Err` here),
/// prompting callers to fall back to `Alignment = 0` (`DEFAULT_ALIGNMENT` / `MSAA_ALIGNMENT`).
/// Returning an illegal intermediate alignment such as 16 KiB tricks engines that check
/// `SizeInBytes == UINT64_MAX` into keeping `Alignment = 4096` and passing unaligned offsets
/// to `CreatePlacedResource`.
pub(crate) fn resolve_placement_alignment(desc: &ResourceDesc, mtl_align: u64) -> Result<u64, CreateError> {
    let hw_align = mtl_align.max(1);
    if desc.is_buffer() {
        return match desc.Alignment {
            0 => {
                let a = if hw_align <= DEFAULT_ALIGNMENT {
                    DEFAULT_ALIGNMENT
                } else {
                    hw_align.checked_next_power_of_two().unwrap_or(hw_align)
                };
                Ok(a)
            }
            DEFAULT_ALIGNMENT if hw_align <= DEFAULT_ALIGNMENT => Ok(DEFAULT_ALIGNMENT),
            a => Err(CreateError::InvalidArg(format!(
                "invalid buffer placement alignment {a:#x} (Metal requires {hw_align:#x})"
            ))),
        };
    }

    if desc.SampleCount > 1 {
        let forbids_small_msaa = desc.Layout != 0;
        return match desc.Alignment {
            0 => {
                let a = if hw_align <= MSAA_ALIGNMENT {
                    MSAA_ALIGNMENT
                } else {
                    hw_align.checked_next_power_of_two().unwrap_or(hw_align)
                };
                Ok(a)
            }
            MSAA_ALIGNMENT if hw_align <= MSAA_ALIGNMENT => Ok(MSAA_ALIGNMENT),
            SMALL_MSAA_ALIGNMENT if !forbids_small_msaa && hw_align <= SMALL_MSAA_ALIGNMENT => {
                Ok(SMALL_MSAA_ALIGNMENT)
            }
            a => Err(CreateError::InvalidArg(format!(
                "MSAA texture placement alignment {a:#x} unsupported (forbids_small_msaa={forbids_small_msaa}, Metal requires {hw_align:#x})"
            ))),
        };
    }

    let forbids_small = desc.Layout != 0
        || (desc.Flags & (resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_DEPTH_STENCIL)) != 0;

    match desc.Alignment {
        0 => {
            let a = if hw_align <= DEFAULT_ALIGNMENT {
                DEFAULT_ALIGNMENT
            } else {
                hw_align.checked_next_power_of_two().unwrap_or(hw_align)
            };
            Ok(a)
        }
        DEFAULT_ALIGNMENT if hw_align <= DEFAULT_ALIGNMENT => Ok(DEFAULT_ALIGNMENT),
        MSAA_ALIGNMENT if hw_align <= MSAA_ALIGNMENT => Ok(MSAA_ALIGNMENT),
        SMALL_ALIGNMENT if !forbids_small && hw_align <= SMALL_ALIGNMENT => Ok(SMALL_ALIGNMENT),
        a => Err(CreateError::InvalidArg(format!(
            "texture placement alignment {a:#x} unsupported (forbids_small={forbids_small}, Metal requires {hw_align:#x})"
        ))),
    }
}

// D3D invalidation cannot be smaller than the placement alignment. In
// particular a small buffer can alias any 4 KiB texture in its 64 KiB
// allocation even if their Metal payload bytes are disjoint.
fn placement_size(bytes: u64, alignment: u64) -> Result<u64, CreateError> {
    bytes.max(1).checked_next_multiple_of(alignment)
        .ok_or_else(|| CreateError::InvalidArg("placement size overflow".into()))
}

/// `GetResourceAllocationInfo` for one desc: (size, alignment). Sizes come
/// from Metal's heap placement requirements, validated and rounded up to the
/// D3D12 placement alignment so placed resources can be sub-allocated in an `MTLHeap`.
pub fn allocation_info(desc: &ResourceDesc) -> Result<(u64, u64), CreateError> {
    let d = super::device().ok_or_else(|| CreateError::Unsupported("no device".into()))?;
    if desc.is_buffer() {
        if desc.Height != 1 || desc.DepthOrArraySize != 1 || desc.Format != 0 {
            return Err(CreateError::InvalidArg(format!("bad buffer desc {desc:?}")));
        }
        let len = (desc.Width as usize).max(1);
        let sa = d.dev.heapBufferSizeAndAlignWithLength_options(
            len,
            MTLResourceOptions::StorageModePrivate | MTLResourceOptions::HazardTrackingModeUntracked,
        );
        let align = resolve_placement_alignment(desc, sa.align as u64)?;
        return Ok((placement_size((sa.size as u64).max(desc.Width), align)?, align));
    }
    let (td, _) = texture_descriptor(desc, MTLTextureUsage::empty())?;
    let sa = d.dev.heapTextureSizeAndAlignWithDescriptor(&td);
    let align = resolve_placement_alignment(desc, sa.align as u64)?;
    Ok((placement_size(sa.size as u64, align)?, align))
}

/// Diagnostic: a colour render target that is also a UAV gets ShaderWrite
/// usage, which may cost it lossless compression. Logs each one (debug) and
/// a running summary (info) at power-of-two counts.
fn note_rt_uav(desc: &ResourceDesc, t: &MtlTexture, label: &str, placed: bool) {
    let f = desc.Flags;
    if f & resource_flags::ALLOW_RENDER_TARGET == 0 || f & resource_flags::ALLOW_UNORDERED_ACCESS == 0 {
        return;
    }
    static COUNT: AtomicU64 = AtomicU64::new(0);
    static LARGE: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    let bytes = MTLResource::allocatedSize(t) as u64;
    let large = desc.Width * desc.Height as u64 >= 1 << 20;
    let n = COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    let nl = LARGE.fetch_add(large as u64, Ordering::Relaxed) + large as u64;
    let total = BYTES.fetch_add(bytes, Ordering::Relaxed) + bytes;
    log::debug!(
        target: "d3d",
        "RT+UAV texture: {}x{}x{} mips {} samples {} {} {:.1} MB{} '{label}'",
        desc.Width,
        desc.Height,
        desc.DepthOrArraySize,
        desc.mip_levels(),
        desc.SampleCount.max(1),
        format::name(desc.Format),
        bytes as f64 / 1048576.0,
        if placed { " placed" } else { "" }
    );
    if n.is_power_of_two() {
        log::info!(target: "d3d", "RT+UAV textures so far: {n} ({nl} >= 1 Mpx), {:.1} MB", total as f64 / 1048576.0);
    }
}

/// True when a heap-placed texture needs production registration at creation in
/// `Device::residency` in addition to its already-resident parent `MTLHeap`.
///
/// A resident `MTLHeap` covers its sub-allocations for ordinary blits and
/// shader accesses. Independently, publishing a default view in a native
/// texture view pool registers that exact source (see `Registration::publish`).
/// `Resource::placed_in` holds
/// an `Arc<Heap>` keeping the parent heap alive and resident for the resource's
/// entire lifetime. However, Metal 4's attachment residency validation can reject
/// placed render-pass attachment textures (`MTLTextureUsage::RenderTarget`, i.e.,
/// `ALLOW_RENDER_TARGET | ALLOW_DEPTH_STENCIL` or `extra_usage` containing
/// `RenderTarget`) when only the parent heap is registered.
#[inline]
pub(crate) fn placed_texture_needs_explicit_residency(
    desc: &ResourceDesc,
    extra_usage: MTLTextureUsage,
) -> bool {
    (desc.Flags & (resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_DEPTH_STENCIL)) != 0
        || extra_usage.contains(MTLTextureUsage::RenderTarget)
}

impl Resource {
    /// `CreateCommittedResource` with default Metal texture usage flags.
    pub fn new_committed_default(desc: &ResourceDesc, heap: &HeapProperties, label: &str) -> Result<Resource, CreateError> {
        Self::new_committed(desc, heap, MTLTextureUsage::empty(), label)
    }

    /// `CreateCommittedResource`.
    pub fn new_committed(desc: &ResourceDesc, heap: &HeapProperties, extra_usage: MTLTextureUsage, label: &str) -> Result<Resource, CreateError> {
        objc2::rc::autoreleasepool(|_| Self::new_committed_inner(desc, heap, extra_usage, label))
    }

    fn new_committed_inner(desc: &ResourceDesc, heap: &HeapProperties, extra_usage: MTLTextureUsage, label: &str) -> Result<Resource, CreateError> {
        let d = super::device().ok_or_else(|| CreateError::Unsupported("no device".into()))?;
        let mut creation_usage = MTLTextureUsage::empty();
        let (backing, gpu_va, mtl_format, committed_bytes) = if desc.is_buffer() {
            if desc.Height != 1 || desc.DepthOrArraySize != 1 || desc.Format != 0 {
                return Err(CreateError::InvalidArg(format!("bad buffer desc {desc:?}")));
            }
            let len = (desc.Width as usize).max(1);
            let opts = match heap.cpu_access() {
                CpuAccess::None => MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked,
                _ => storage_options(heap),
            };
            let b = d
                .dev
                .newBufferWithLength_options(len, opts)
                .ok_or_else(|| CreateError::OutOfMemory(format!("newBuffer({len})")))?;
            let va = b.gpuAddress();
            let alloc = (MTLResource::allocatedSize(&*b) as u64).max(len as u64);
            super::device::note_cbuf_alloc(alloc);
            if cfg!(target_os = "ios") && alloc >= (16 << 20) {
                log::info!(target: "d3d", "large cbuf: {:.1} MiB heap_type={} label={label:?}", alloc as f64 / 1048576.0, heap.Type);
            }
            record_buffer_va(va, len as u64);
            (Backing::Buffer(b), va, MTLPixelFormat::Invalid, alloc)
        } else {
            if heap.cpu_access() != CpuAccess::None {
                return Err(CreateError::Unsupported(format!("texture on a CPU-visible heap ({:?})", heap)));
            }
            let (td, fmt) = texture_descriptor(desc, extra_usage)?;
            let t = d.dev.newTextureWithDescriptor(&td).ok_or_else(|| CreateError::OutOfMemory(format!("newTexture({desc:?})")))?;
            let alloc = MTLResource::allocatedSize(&*t) as u64;
            super::device::note_ctex_alloc(alloc);
            if cfg!(target_os = "ios") && alloc >= (16 << 20) {
                log::info!(
                    target: "d3d",
                    "large ctex: {:.1} MiB {}x{}x{} mips={} fmt={} flags={:#x} label={label:?}",
                    alloc as f64 / 1048576.0,
                    desc.Width,
                    desc.Height,
                    desc.DepthOrArraySize,
                    desc.mip_levels(),
                    format::name(desc.Format),
                    desc.Flags
                );
            }
            note_rt_uav(desc, &t, label, false);
            if super::native::enabled() {
                creation_usage = td.usage();
            }
            (Backing::Texture(t), 0, fmt, alloc)
        };
        let mut norm_desc = *desc;
        if !norm_desc.is_buffer() && norm_desc.MipLevels == 0 {
            norm_desc.MipLevels = norm_desc.mip_levels() as u16;
        }
        let base_handle_kinds = desc_handle_kind_mask(&norm_desc);
        let mut r = Resource {
            desc: norm_desc,
            heap: *heap,
            backing,
            gpu_va,
            mtl_format,
            native: None,
            views: Mutex::new(HashMap::new()),
            buffer_views: Mutex::new(HashMap::new()),
            pooled_views: Mutex::new(HashMap::new()),
            pooled_buffer_views: Mutex::new(HashMap::new()),
            cpu_mirror: Mutex::new(Vec::new()),
            registered_key: std::sync::atomic::AtomicUsize::new(0),
            uav_tracked_key: std::sync::atomic::AtomicUsize::new(0),
            created_epoch: super::queue::submit_epoch(),
            view_epoch: std::sync::atomic::AtomicU64::new(u64::MAX),
            gpu_used: std::sync::atomic::AtomicBool::new(false),
            ts_rb_flags: std::sync::atomic::AtomicU8::new(0),
            base_handle_kinds,
            extra_view_kinds: std::sync::atomic::AtomicU32::new(0),
            placed_uid: 0,
            placed_span: (0, 0),
            placed_alias: None,
            committed_bytes,
            explicit_resident: true,
            placed_in: None,
        };
        r.set_label(label);
        d.add_resident(r.allocation());
        r.native = super::native::Registration::new(&r, true, None, creation_usage);
        #[cfg(target_os = "macos")]
        super::dispatch_snapshot::record_resource(&r, None);
        Ok(r)
    }

    /// `CreatePlacedResource` with default Metal texture usage flags.
    pub fn new_placed_default(heap: &std::sync::Arc<super::heap::Heap>, offset: u64, desc: &ResourceDesc, label: &str) -> Result<Resource, CreateError> {
        Self::new_placed(heap, offset, desc, MTLTextureUsage::empty(), label)
    }

    /// `CreatePlacedResource`: sub-allocate from `heap` at `offset`.
    pub fn new_placed(heap: &std::sync::Arc<super::heap::Heap>, offset: u64, desc: &ResourceDesc, extra_usage: MTLTextureUsage, label: &str) -> Result<Resource, CreateError> {
        objc2::rc::autoreleasepool(|_| Self::new_placed_inner(heap, offset, desc, extra_usage, label))
    }

    fn new_placed_inner(heap: &std::sync::Arc<super::heap::Heap>, offset: u64, desc: &ResourceDesc, extra_usage: MTLTextureUsage, label: &str) -> Result<Resource, CreateError> {
        let d = super::device().ok_or_else(|| CreateError::Unsupported("no device".into()))?;
        let hp = heap.desc.Properties;
        let heap_cap = heap.heap.size() as u64;
        let mut creation_usage = MTLTextureUsage::empty();
        let (backing, gpu_va, mtl_format, alloc_len) = if desc.is_buffer() {
            if desc.Height != 1 || desc.DepthOrArraySize != 1 || desc.Format != 0 {
                return Err(CreateError::InvalidArg(format!("bad buffer desc {desc:?}")));
            }
            let len = (desc.Width as usize).max(1);
            let opts = heap.heap.resourceOptions();
            let sa = d.dev.heapBufferSizeAndAlignWithLength_options(len, opts);
            let hw_align = (sa.align as u64).max(1);
            let req_align = resolve_placement_alignment(desc, hw_align)?;
            if offset % hw_align != 0 {
                return Err(CreateError::InvalidArg(format!(
                    "placed buffer offset {offset:#x} not aligned to Metal requirement {hw_align:#x}"
                )));
            }
            let req_end = offset
                .checked_add((sa.size as u64).max(len as u64))
                .ok_or_else(|| CreateError::InvalidArg(format!("buffer offset overflow at {offset:#x}")))?;
            if offset.checked_add(len as u64).is_none_or(|end| end > heap.desc.SizeInBytes) || req_end > heap_cap {
                return Err(CreateError::InvalidArg(format!(
                    "buffer [{offset:#x}, +{len:#x}) outside heap of {:#x} (mtl {heap_cap:#x})",
                    heap.desc.SizeInBytes
                )));
            }
            let b = unsafe { heap.heap.newBufferWithLength_options_offset(len, opts, offset as usize) }
                .ok_or_else(|| CreateError::OutOfMemory(format!("heap newBuffer({len}) at {offset:#x}")))?;
            let va = b.gpuAddress();
            let alen = placement_size(
                (MTLResource::allocatedSize(&*b) as u64).max(sa.size as u64).max(len as u64),
                req_align,
            )?;
            (Backing::Buffer(b), va, MTLPixelFormat::Invalid, alen)
        } else {
            if hp.cpu_access() != CpuAccess::None {
                return Err(CreateError::Unsupported(format!("texture on a CPU-visible heap ({hp:?})")));
            }
            let (td, fmt) = texture_descriptor(desc, extra_usage)?;
            let sa = d.dev.heapTextureSizeAndAlignWithDescriptor(&td);
            let hw_align = (sa.align as u64).max(1);
            let req_align = resolve_placement_alignment(desc, hw_align)?;
            if offset % hw_align != 0 {
                return Err(CreateError::InvalidArg(format!(
                    "placed texture offset {offset:#x} not aligned to Metal requirement {hw_align:#x} (desc.Alignment={:#x}, required={req_align:#x})",
                    desc.Alignment
                )));
            }
            let req_size = (sa.size as u64).max(1);
            if offset.checked_add(req_size).is_none_or(|end| end > heap_cap) {
                return Err(CreateError::InvalidArg(format!(
                    "placed texture [{offset:#x}, +{req_size:#x}) outside heap of {heap_cap:#x}"
                )));
            }
            let t = unsafe { heap.heap.newTextureWithDescriptor_offset(&td, offset as usize) }
                .ok_or_else(|| CreateError::OutOfMemory(format!("heap newTexture({desc:?}) at {offset:#x}")))?;
            let alen = placement_size((MTLResource::allocatedSize(&*t) as u64).max(req_size), req_align)?;
            note_rt_uav(desc, &t, label, true);
            if super::native::enabled() {
                creation_usage = td.usage();
            }
            (Backing::Texture(t), 0, fmt, alen)
        };
        let mut norm_desc = *desc;
        if !norm_desc.is_buffer() && norm_desc.MipLevels == 0 {
            norm_desc.MipLevels = norm_desc.mip_levels() as u16;
        }
        let base_handle_kinds = desc_handle_kind_mask(&norm_desc);
        let lo = offset;
        let hi = offset.checked_add(alloc_len)
            .ok_or_else(|| CreateError::InvalidArg("placement end overflow".into()))?;
        if desc.is_buffer() {
            let len = desc.Width.max(1);
            record_buffer_va(gpu_va, len);
            let retired = crate::rt::accel::evict_range(gpu_va, len);
            if !retired.is_empty() {
                super::queue::defer_release_all(retired);
            }
        }
        let cur_epoch = super::queue::submit_epoch();
        let (placed_uid, placed_alias) = {
            let mut tr = heap.placed_spans.lock().unwrap();
            tr.next_uid = tr.next_uid.wrapping_add(1).max(1);
            let uid = tr.next_uid;
            let mut my_alias = false;
            for &(_, o_lo, o_hi, ref o_flag) in &tr.live {
                if lo < o_hi && o_lo < hi {
                    my_alias = true;
                    o_flag.store(true, Ordering::Release);
                }
            }
            if !my_alias {
                for &(r_lo, r_hi, r_epoch) in &tr.retired {
                    if cur_epoch <= r_epoch.saturating_add(2) && lo < r_hi && r_lo < hi {
                        my_alias = true;
                        break;
                    }
                }
            }
            if my_alias {
                ANY_PLACED_ALIAS.store(true, Ordering::Relaxed);
            }
            let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(my_alias));
            tr.live.push((uid, lo, hi, flag.clone()));
            (uid, flag)
        };
        // Shader validation checks the named texture even for an access
        // covered by a resident heap. Register its actual allocation for
        // the full lease, including utility kernels and reference shaders
        // that do not publish a default view through the native pool.
        let explicit_resident = matches!(backing, Backing::Texture(_))
            && (d.shader_validation || placed_texture_needs_explicit_residency(&norm_desc, extra_usage));
        let mut r = Resource {
            desc: norm_desc,
            heap: hp,
            backing,
            gpu_va,
            mtl_format,
            native: None,
            views: Mutex::new(HashMap::new()),
            buffer_views: Mutex::new(HashMap::new()),
            pooled_views: Mutex::new(HashMap::new()),
            pooled_buffer_views: Mutex::new(HashMap::new()),
            cpu_mirror: Mutex::new(Vec::new()),
            registered_key: std::sync::atomic::AtomicUsize::new(0),
            uav_tracked_key: std::sync::atomic::AtomicUsize::new(0),
            created_epoch: 0,
            view_epoch: std::sync::atomic::AtomicU64::new(0),
            gpu_used: std::sync::atomic::AtomicBool::new(true),
            ts_rb_flags: std::sync::atomic::AtomicU8::new(0),
            base_handle_kinds,
            extra_view_kinds: std::sync::atomic::AtomicU32::new(0),
            placed_uid,
            placed_span: (lo, hi),
            placed_alias: Some(placed_alias),
            committed_bytes: 0,
            explicit_resident,
            placed_in: Some(heap.clone()),
        };
        r.set_label(label);
        if r.explicit_resident {
            d.add_resident(r.allocation());
        }
        r.native = super::native::Registration::new(&r, r.explicit_resident, r.placed_alias.clone(), creation_usage);
        #[cfg(target_os = "macos")]
        super::dispatch_snapshot::record_resource(&r, Some((std::sync::Arc::as_ptr(heap) as usize, lo, hi)));
        Ok(r)
    }

    /// Latched optimization hint. Set when this placement has overlapped
    /// another live allocation or one retired within two submit epochs.
    /// This does not identify the resources active in a particular command.
    #[inline]
    pub fn may_alias_placed(&self) -> bool {
        self.placed_alias
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Acquire))
    }

    #[inline]
    pub fn handle_kind_mask(&self) -> u32 {
        self.base_handle_kinds | self.extra_view_kinds.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn note_view_kind(&self, mask: u32) {
        if (mask & !self.base_handle_kinds) != 0 {
            self.extra_view_kinds.fetch_or(mask, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn mark_gpu_used(&self) {
        if !self.gpu_used.load(Ordering::Relaxed) {
            self.gpu_used.store(true, Ordering::Relaxed);
        }
    }

    /// True when this standalone committed resource has never been recorded into prior
    /// GPU work and could not have been accessed by any prior submitted `Fragment` stage.
    #[inline]
    pub fn is_fresh_nonfrag_blit_safe(&self) -> bool {
        if self.placed_in.is_some() || self.gpu_used.load(Ordering::Relaxed) {
            return false;
        }
        let cur = super::queue::submit_epoch();
        if self.created_epoch == cur {
            return true;
        }
        !self.desc.is_buffer()
            && (self.desc.Flags
                & (resource_flags::ALLOW_RENDER_TARGET
                    | resource_flags::ALLOW_DEPTH_STENCIL
                    | resource_flags::ALLOW_UNORDERED_ACCESS))
                == 0
            && self.view_epoch.load(Ordering::Relaxed) >= cur
    }

    #[inline]
    pub(crate) fn note_uav_tracked_key(&self, key: usize) -> usize {
        self.uav_tracked_key.swap(key, Ordering::Relaxed)
    }

    /// Record this `Resource`'s stable heap address (`&*Arc<Resource> as *const Resource as usize`)
    /// in the process-wide `ResRegistry` so compute descriptor-table / root-VA bindings can resolve
    /// `gpu_va` and `MTLResourceID` back to D3D12 resource identity keys (`r_key`).
    #[inline]
    pub fn register_ptr(&self) {
        let key = self as *const Resource as usize;
        if self.registered_key.load(Ordering::Relaxed) == key {
            return;
        }
        let prev = self.registered_key.swap(key, Ordering::Relaxed);
        if prev == key {
            return;
        }
        let views = self.views.lock().unwrap();
        let bviews = self.buffer_views.lock().unwrap();
        let pviews = self.pooled_views.lock().unwrap();
        let pbviews = self.pooled_buffer_views.lock().unwrap();
        let mut reg = res_registry().write().unwrap();
        if super::linear::track_bindings() {
            reg.linear.remove(&prev);
            if self.placed_in.is_none() {
                let tex = self.texture().filter(|t| t.textureType() == MTLTextureType::Type2D);
                let published = tex.and_then(|t| pviews.get(&ViewKey {
                    format: self.mtl_format.0, ty: t.textureType().0,
                    mips: (0, t.mipmapLevelCount() as u32), slices: (0, 1),
                    swizzle: SWIZZLE_IDENTITY, min_lod_bits: 0,
                })).map(|p| p.id);
                reg.linear.insert(key, LinearBacking { flags: self.desc.Flags, texture: tex.map(mtl_tex_id), published });
            }
        }
        if prev != 0 && self.gpu_va != 0 {
            reg.remove_buffer(self.gpu_va, prev);
        }
        if self.gpu_va != 0 {
            reg.insert_buffer(self.gpu_va, self.gpu_va + self.desc.Width.max(1), key);
        }
        if let Some(t) = self.texture() {
            reg.insert_tex_id(mtl_tex_id(t), key);
        }
        for tv in views.values() {
            reg.insert_tex_id(mtl_tex_id(tv), key);
        }
        for tv in bviews.values() {
            reg.insert_tex_id(mtl_tex_id(tv), key);
        }
        for pv in pviews.values() {
            reg.insert_tex_id(pv.id, key);
        }
        for pv in pbviews.values() {
            reg.insert_tex_id(pv.id, key);
        }
    }

    pub fn allocation(&self) -> &ProtocolObject<dyn MTLAllocation> {
        match &self.backing {
            Backing::Buffer(b) => ProtocolObject::from_ref(&**b),
            Backing::Texture(t) => ProtocolObject::from_ref(&**t),
        }
    }

    /// Allocated backing size in bytes as reported by Metal (`MTLAllocation::allocatedSize`).
    pub fn allocated_bytes(&self) -> u64 {
        match &self.backing {
            Backing::Buffer(b) => MTLAllocation::allocatedSize(&**b) as u64,
            Backing::Texture(t) => MTLAllocation::allocatedSize(&**t) as u64,
        }
    }

    pub fn set_label(&self, s: &str) {
        if s.is_empty() {
            return;
        }
        let ns = objc2_foundation::NSString::from_str(s);
        match &self.backing {
            Backing::Buffer(b) => b.setLabel(Some(&ns)),
            Backing::Texture(t) => t.setLabel(Some(&ns)),
        }
    }

    pub fn buffer(&self) -> Option<&MtlBuffer> {
        match &self.backing {
            Backing::Buffer(b) => Some(b),
            _ => None,
        }
    }

    pub fn texture(&self) -> Option<&MtlTexture> {
        match &self.backing {
            Backing::Texture(t) => Some(t),
            _ => None,
        }
    }

    /// CPU pointer of a mappable buffer.
    pub fn cpu_ptr(&self) -> Option<*mut u8> {
        match &self.backing {
            Backing::Buffer(b) if self.heap.cpu_access() != CpuAccess::None => Some(b.contents().as_ptr() as *mut u8),
            _ => None,
        }
    }

    /// Record a CPU-visible upload into `self.cpu_mirror` so CPU-staged private
    /// buffers (such as indirect argument buffers) can be inspected on the CPU.
    pub fn record_cpu_copy(&self, dst_off: u64, src_bytes: &[u8]) {
        if self.cpu_ptr().is_some() || src_bytes.is_empty() {
            return;
        }
        let end = (dst_off as usize).saturating_add(src_bytes.len());
        if end > (16 << 20) {
            return;
        }
        let mut m = self.cpu_mirror.lock().unwrap();
        if m.len() < end {
            m.resize(end, 0);
        }
        m[dst_off as usize..end].copy_from_slice(src_bytes);
    }

    /// Zero-copy CPU slice of a `StorageModeShared` buffer on unified memory.
    pub fn shared_slice(&self, offset: u64, len: usize) -> Option<&[u8]> {
        if let Backing::Buffer(b) = &self.backing {
            if b.storageMode() == MTLStorageMode::Shared {
                let p = b.contents().as_ptr() as *const u8;
                let total = b.length();
                let off = offset as usize;
                if off >= total {
                    return None;
                }
                let avail = (total - off).min(len);
                return Some(unsafe { std::slice::from_raw_parts(p.add(off), avail) });
            }
        }
        None
    }

    /// Read up to `len` bytes starting at `offset` from a mappable or shared
    /// buffer, or its `cpu_mirror` if populated via `CopyBufferRegion` / `CopyResource`.
    pub fn cpu_bytes(&self, offset: u64, len: usize) -> Option<Vec<u8>> {
        if let Some(s) = self.shared_slice(offset, len) {
            return Some(s.to_vec());
        }
        let m = self.cpu_mirror.lock().unwrap();
        let off = offset as usize;
        if off >= m.len() {
            return None;
        }
        let avail = (m.len() - off).min(len);
        Some(m[off..off + avail].to_vec())
    }

    /// A texture (view) with `fmt`, mip range and slice range, cached on the
    /// resource. Returns the base texture when nothing differs.
    pub fn texture_view(&self, fmt: MTLPixelFormat, ty: MTLTextureType, mips: (u32, u32), slices: (u32, u32)) -> Option<Retained<MtlTexture>> {
        self.texture_view_swizzled(fmt, ty, mips, slices, SWIZZLE_IDENTITY)
    }

    /// [`Self::texture_view`] with a component swizzle (packed
    /// `MTLTextureSwizzle` bytes r,g,b,a).
    pub fn texture_view_swizzled(&self, fmt: MTLPixelFormat, ty: MTLTextureType, mips: (u32, u32), slices: (u32, u32), swizzle: u32) -> Option<Retained<MtlTexture>> {
        self.texture_view_swizzled_min_lod(fmt, ty, mips, slices, swizzle, 0.0)
    }

    /// [`Self::texture_view_swizzled`] with an optional Metal 4.1 (`macOS 27` / `iOS 27`)
    /// `MTLTextureViewDescriptor.minLOD` clamp (`min_lod` is resource-relative, matching
    /// D3D12 `ResourceMinLODClamp` and D3D11 `SetResourceMinLOD`).
    ///
    /// Active when `min_lod > mips.0` and `Device::supports_texture_view_min_lod()` (`Apple10`+
    /// with `PORT_METAL41_VIEW_MIN_LOD` / `PORT_METAL41`); falls back cleanly to standard
    /// texture views on `Apple9` and earlier, on macOS 26, or when disabled.
    pub fn texture_view_swizzled_min_lod(
        &self,
        fmt: MTLPixelFormat,
        ty: MTLTextureType,
        mips: (u32, u32),
        slices: (u32, u32),
        swizzle: u32,
        min_lod: f32,
    ) -> Option<Retained<MtlTexture>> {
        self.view_epoch.fetch_min(super::queue::submit_epoch(), Ordering::Relaxed);
        let t = self.texture()?;
        let full_mips = (0, t.mipmapLevelCount() as u32);
        let full_slices = (0, (t.arrayLength() as u32).max(1) * if t.textureType() == MTLTextureType::TypeCube || t.textureType() == MTLTextureType::TypeCubeArray { 6 } else { 1 });
        // Metal 4.1 applies `MTLTextureViewDescriptor.minLOD` after adding `levelRange.location`
        // (`mips.0`), so both D3D `ResourceMinLODClamp` and Metal `minLOD` are resource-relative.
        let abs_min_lod = if super::device().is_some_and(|d| d.supports_texture_view_min_lod()) {
            resolve_view_min_lod(mips, min_lod)
        } else {
            0.0
        };
        let min_lod_bits = if abs_min_lod > 0.0 { abs_min_lod.to_bits() } else { 0 };
        if fmt == self.mtl_format
            && ty == t.textureType()
            && mips == full_mips
            && slices == full_slices
            && swizzle == SWIZZLE_IDENTITY
            && min_lod_bits == 0
        {
            return Some(t.retain());
        }
        let key = ViewKey { format: fmt.0, ty: ty.0, mips, slices, swizzle, min_lod_bits };
        let mut v = self.views.lock().unwrap();
        if let Some(x) = v.get(&key) {
            return Some(x.clone());
        }
        let levels = objc2_foundation::NSRange::new(mips.0 as usize, mips.1 as usize);
        let sl = objc2_foundation::NSRange::new(slices.0 as usize, slices.1 as usize);
        let view_with_min_lod = if min_lod_bits != 0 {
            unsafe {
                create_texture_view_with_min_lod(t, fmt, ty, levels, sl, swizzle, abs_min_lod)
            }
        } else {
            None
        };
        let view = match view_with_min_lod {
            Some(tv) => tv,
            None => unsafe {
                if swizzle == SWIZZLE_IDENTITY {
                    t.newTextureViewWithPixelFormat_textureType_levels_slices(fmt, ty, levels, sl)
                } else {
                    t.newTextureViewWithPixelFormat_textureType_levels_slices_swizzle(fmt, ty, levels, sl, unpack_swizzle(swizzle))
                }
            }?,
        };
        let rk = self.registered_key.load(Ordering::Relaxed);
        if rk != 0 {
            res_registry().write().unwrap().insert_tex_id(mtl_tex_id(&view), rk);
        }
        #[cfg(target_os = "macos")]
        super::dispatch_snapshot::record_view(self, key, || mtl_tex_id(&view));
        v.insert(key, view.clone());
        Some(view)
    }

    /// A texture-buffer view (typed buffer SRV/UAV) over `elements`
    /// elements of `fmt` starting at byte `offset` (which must satisfy the
    /// device's texture-buffer alignment).
    pub fn buffer_texture_view(&self, fmt: MTLPixelFormat, offset: u64, elements: u64, writable: bool) -> Option<Retained<MtlTexture>> {
        self.buffer_texture_view_swizzled(fmt, offset, elements, writable, SWIZZLE_IDENTITY)
    }

    /// [`Self::buffer_texture_view`] with a packed `MTLTextureSwizzle` (r,g,b,a bytes;
    /// must be [`SWIZZLE_IDENTITY`] when `writable` is true).
    pub fn buffer_texture_view_swizzled(
        &self,
        fmt: MTLPixelFormat,
        offset: u64,
        elements: u64,
        writable: bool,
        swizzle: u32,
    ) -> Option<Retained<MtlTexture>> {
        self.buffer_texture(fmt, offset, elements, writable, swizzle, false)
    }

    pub(super) fn counter_texture(&self, offset: u64, elements: u64) -> Option<(u64, dxil_metal::native_dxil::CounterView)> {
        if super::device()?.apple_gpu_family < 6 {
            return None;
        }
        // A real view supplies identity, extent and backing. Retain it in
        // buffer_views even when ordinary views use the Metal view pool.
        let t = self.buffer_texture(MTLPixelFormat::R32Uint, offset, elements, true, SWIZZLE_IDENTITY, true)?;
        let fact = dxil_metal::native_dxil::CounterView::from_metal(&t, counter_usage()).ok()?;
        let key = BufferViewKey { format: MTLPixelFormat::R32Uint.0, offset, elements, writable: true, swizzle: SWIZZLE_IDENTITY };
        Some((self.native_buffer_id(key, true, &t)?, fact))
    }

    fn buffer_texture(
        &self,
        fmt: MTLPixelFormat,
        offset: u64,
        elements: u64,
        writable: bool,
        swizzle: u32,
        counter_atomic: bool,
    ) -> Option<Retained<MtlTexture>> {
        self.view_epoch.fetch_min(super::queue::submit_epoch(), Ordering::Relaxed);
        let dev = super::device()?;
        let b = self.buffer()?;
        let key = BufferViewKey { format: fmt.0, offset, elements, writable, swizzle };
        let mut v = self.buffer_views.lock().unwrap();
        if let Some(x) = v.get(&(key, counter_atomic)) {
            return Some(x.clone());
        }
        let bytes_per_row = match validate_buffer_texture_view_args(dev, b, fmt, offset, elements, writable, swizzle) {
            Ok(bpr) => bpr,
            Err(e) => {
                log::warn!(target: "d3d", "buffer_texture_view rejected: {e}");
                return None;
            }
        };
        let td = make_buffer_texture_descriptor(b, fmt, elements, writable, swizzle);
        if counter_atomic {
            td.setUsage(counter_usage());
        }
        let t = b.newTextureWithDescriptor_offset_bytesPerRow(&td, offset as usize, bytes_per_row as usize)?;
        let rk = self.registered_key.load(Ordering::Relaxed);
        if rk != 0 {
            res_registry().write().unwrap().insert_tex_id(mtl_tex_id(&t), rk);
        }
        #[cfg(target_os = "macos")]
        super::dispatch_snapshot::record_view(self, key, || mtl_tex_id(&t));
        v.insert((key, counter_atomic), t.clone());
        Some(t)
    }

    /// Lightweight `MTLResourceID` for a shader-visible texture view.
    ///
    /// Native registrations use reserved IDs even for identity views. Other
    /// resources return the base texture's ID for identity views, reuse an
    /// already-cached view, or allocate from the Metal 4 [`super::view_pool`]
    /// without constructing an Objective-C `MTLTexture` object (falling back to
    /// [`Self::texture_view_swizzled`] when pooling is disabled or unavailable).
    pub fn texture_view_id(&self, fmt: MTLPixelFormat, ty: MTLTextureType, mips: (u32, u32), slices: (u32, u32)) -> Option<u64> {
        self.texture_view_id_swizzled(fmt, ty, mips, slices, SWIZZLE_IDENTITY)
    }

    /// [`Self::texture_view_id`] with a packed `MTLTextureSwizzle` (r,g,b,a bytes).
    pub fn texture_view_id_swizzled(&self, fmt: MTLPixelFormat, ty: MTLTextureType, mips: (u32, u32), slices: (u32, u32), swizzle: u32) -> Option<u64> {
        self.texture_view_id_swizzled_min_lod(fmt, ty, mips, slices, swizzle, 0.0)
    }

    /// [`Self::texture_view_id_swizzled`] with an optional Metal 4.1 (`Apple10`+)
    /// `MTLTextureViewDescriptor.minLOD` clamp (`min_lod` is resource-relative, matching
    /// D3D12 `ResourceMinLODClamp` and D3D11 `SetResourceMinLOD`).
    ///
    /// When `PORT_METAL41_VIEW_MIN_LOD` is off or the GPU is `< Apple10`, `min_lod_bits == 0`
    /// and this takes the exact baseline `MTLTextureViewPool` path.
    pub fn texture_view_id_swizzled_min_lod(
        &self,
        fmt: MTLPixelFormat,
        ty: MTLTextureType,
        mips: (u32, u32),
        slices: (u32, u32),
        swizzle: u32,
        min_lod: f32,
    ) -> Option<u64> {
        self.view_epoch.fetch_min(super::queue::submit_epoch(), Ordering::Relaxed);
        let t = self.texture()?;
        let full_mips = (0, t.mipmapLevelCount() as u32);
        let full_slices = (0, (t.arrayLength() as u32).max(1) * if t.textureType() == MTLTextureType::TypeCube || t.textureType() == MTLTextureType::TypeCubeArray { 6 } else { 1 });
        let abs_min_lod = if super::device().is_some_and(|d| d.supports_texture_view_min_lod()) {
            resolve_view_min_lod(mips, min_lod)
        } else {
            0.0
        };
        let min_lod_bits = if abs_min_lod > 0.0 { abs_min_lod.to_bits() } else { 0 };
        let key = ViewKey { format: fmt.0, ty: ty.0, mips, slices, swizzle, min_lod_bits };
        if self.native.is_some() {
            if let Some(p) = self.pooled_views.lock().unwrap().get(&key) {
                return Some(p.id);
            }
            let view = self.texture_view_swizzled_min_lod(fmt, ty, mips, slices, swizzle, min_lod)?;
            return self.native_texture_id(key, &view);
        }
        if fmt == self.mtl_format
            && ty == t.textureType()
            && mips == full_mips
            && slices == full_slices
            && swizzle == SWIZZLE_IDENTITY
            && min_lod_bits == 0
        {
            return Some(mtl_tex_id(t));
        }
        if let Some(existing) = self.views.lock().unwrap().get(&key) {
            return Some(mtl_tex_id(existing));
        }
        {
            let mut pv_map = self.pooled_views.lock().unwrap();
            if let Some(pv) = pv_map.get(&key) {
                return Some(pv.id);
            }
            if let Some(pv) = super::view_pool::create_texture_view_with_min_lod(
                t,
                fmt,
                ty,
                mips,
                slices,
                unpack_swizzle(swizzle),
                abs_min_lod,
            ) {
                let rk = self.registered_key.load(Ordering::Relaxed);
                if rk != 0 {
                    res_registry().write().unwrap().insert_tex_id(pv.id, rk);
                }
                #[cfg(target_os = "macos")]
                super::dispatch_snapshot::record_view(self, key, || pv.id);
                pv_map.insert(key, pv);
                return Some(pv.id);
            }
        }
        self.texture_view_swizzled_min_lod(fmt, ty, mips, slices, swizzle, min_lod).map(|v| mtl_tex_id(&v))
    }

    /// Lightweight `MTLResourceID` for a shader-visible typed-buffer or UAV
    /// counter texture-buffer view, backed by Metal 4 [`super::view_pool`] when
    /// enabled (falling back to [`Self::buffer_texture_view`]).
    pub fn buffer_texture_view_id(&self, fmt: MTLPixelFormat, offset: u64, elements: u64, writable: bool) -> Option<u64> {
        self.buffer_texture_view_id_swizzled(fmt, offset, elements, writable, SWIZZLE_IDENTITY)
    }

    /// [`Self::buffer_texture_view_id`] with a packed `MTLTextureSwizzle` (r,g,b,a bytes;
    /// must be [`SWIZZLE_IDENTITY`] when `writable` is true).
    pub fn buffer_texture_view_id_swizzled(
        &self,
        fmt: MTLPixelFormat,
        offset: u64,
        elements: u64,
        writable: bool,
        swizzle: u32,
    ) -> Option<u64> {
        self.view_epoch.fetch_min(super::queue::submit_epoch(), Ordering::Relaxed);
        let dev = super::device()?;
        let b = self.buffer()?;
        let key = BufferViewKey { format: fmt.0, offset, elements, writable, swizzle };
        if self.native.is_some() {
            if let Some(p) = self.pooled_buffer_views.lock().unwrap().get(&(key, false)) {
                return Some(p.id);
            }
            let view = self.buffer_texture_view_swizzled(fmt, offset, elements, writable, swizzle)?;
            return self.native_buffer_id(key, false, &view);
        }
        if let Some(existing) = self.buffer_views.lock().unwrap().get(&(key, false)) {
            return Some(mtl_tex_id(existing));
        }
        {
            let mut pbv_map = self.pooled_buffer_views.lock().unwrap();
            if let Some(pv) = pbv_map.get(&(key, false)) {
                return Some(pv.id);
            }
            let bytes_per_row = match validate_buffer_texture_view_args(dev, b, fmt, offset, elements, writable, swizzle) {
                Ok(bpr) => bpr,
                Err(e) => {
                    log::warn!(target: "d3d", "buffer_texture_view_id rejected: {e}");
                    return None;
                }
            };
            if super::view_pool::enabled() {
                let td = make_buffer_texture_descriptor(b, fmt, elements, writable, swizzle);
                if let Some(pv) = super::view_pool::create_buffer_texture_view(b, &td, offset, bytes_per_row) {
                    let rk = self.registered_key.load(Ordering::Relaxed);
                    if rk != 0 {
                        res_registry().write().unwrap().insert_tex_id(pv.id, rk);
                    }
                    #[cfg(target_os = "macos")]
                    super::dispatch_snapshot::record_view(self, key, || pv.id);
                    pbv_map.insert((key, false), pv);
                    return Some(pv.id);
                }
            }
        }
        self.buffer_texture_view_swizzled(fmt, offset, elements, writable, swizzle).map(|v| mtl_tex_id(&v))
    }
}

/// Validates every Metal precondition for creating a `MTLTextureTypeTextureBuffer` view
/// (either pooled via `MTLTextureViewPool` or direct via `newTextureWithDescriptor:offset:bytesPerRow:`)
/// before constructing an `MTLTextureDescriptor`, preventing fatal `SIGABRT` assertions
/// inside `-[MTLTextureDescriptorInternal validateWithDevice:]` and `MTLDebugBuffer`.
///
/// Returns the required `bytesPerRow` (`elements * bpe`) on success.
fn validate_buffer_texture_view_args(
    dev: &super::Device,
    b: &MtlBuffer,
    fmt: MTLPixelFormat,
    offset: u64,
    elements: u64,
    writable: bool,
    swizzle: u32,
) -> Result<u64, String> {
    if !is_texture_buffer_format_supported(dev, fmt, writable) {
        return Err(format!("unsupported texture-buffer format {fmt:?} (writable={writable})"));
    }
    if swizzle.to_le_bytes().iter().any(|&channel| channel > 5) {
        return Err(format!("invalid texture-buffer swizzle {swizzle:#x}"));
    }
    if writable && swizzle != SWIZZLE_IDENTITY {
        return Err(format!("writable texture-buffer view cannot carry non-identity swizzle {swizzle:#x}"));
    }
    if elements == 0 || elements > MAX_TEXTURE_BUFFER_WIDTH {
        return Err(format!(
            "texture-buffer width {elements} outside valid range 1..={MAX_TEXTURE_BUFFER_WIDTH}"
        ));
    }
    let bpe = texture_buffer_bpe(fmt);
    if bpe == 0 {
        return Err(format!("unknown texel byte size for texture-buffer format {fmt:?}"));
    }
    let bytes_per_row = elements
        .checked_mul(bpe)
        .ok_or_else(|| format!("texture-buffer bytesPerRow overflow ({elements} * {bpe})"))?;
    let align = dev.dev.minimumTextureBufferAlignmentForPixelFormat(fmt).max(1) as u64;
    if offset % align != 0 {
        return Err(format!(
            "texture-buffer offset {offset} not aligned to {align} for {fmt:?}"
        ));
    }
    let buf_len = b.length() as u64;
    let end = offset
        .checked_add(bytes_per_row)
        .ok_or_else(|| format!("texture-buffer end overflow ({offset} + {bytes_per_row})"))?;
    if end > buf_len {
        return Err(format!(
            "texture-buffer span [{offset}, {end}) exceeds MTLBuffer length {buf_len}"
        ));
    }
    Ok(bytes_per_row)
}

fn counter_usage() -> MTLTextureUsage {
    MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderAtomic
}

fn make_buffer_texture_descriptor(
    b: &MtlBuffer,
    fmt: MTLPixelFormat,
    elements: u64,
    writable: bool,
    swizzle: u32,
) -> Retained<MTLTextureDescriptor> {
    let td = unsafe {
        MTLTextureDescriptor::textureBufferDescriptorWithPixelFormat_width_resourceOptions_usage(
            fmt,
            elements as usize,
            b.resourceOptions(),
            if writable {
                MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite | MTLTextureUsage::PixelFormatView
            } else {
                MTLTextureUsage::ShaderRead
            },
        )
    };
    if swizzle != SWIZZLE_IDENTITY {
        td.setSwizzle(unpack_swizzle(swizzle));
    }
    td
}

/// Resolves a Direct3D resource-relative `ResourceMinLODClamp` / `SetResourceMinLOD`
/// into a Metal 4.1 `MTLTextureViewDescriptor.minLOD` (also resource-relative, applied
/// after adding `levelRange.location` = `mips.0`).
///
/// Returns `0.0` when `min_lod` does not restrict beyond `mips.0` (`MostDetailedMip`),
/// otherwise clamps to `mips.0 + mips.1` (`levelRange.location + levelRange.length`).
pub(crate) fn resolve_view_min_lod(mips: (u32, u32), min_lod: f32) -> f32 {
    if !min_lod.is_finite() || min_lod <= mips.0 as f32 || mips.1 == 0 {
        return 0.0;
    }
    let max_abs_lod = mips.0.saturating_add(mips.1) as f32;
    min_lod.min(max_abs_lod)
}

/// True when Apple10+ hardware `MTLTextureViewDescriptor.minLOD` covers `min_lod`
/// on a texture view with mip range `mips` (so software `ResourceMinLODClamp`
/// can be skipped via `PF_SPEC_ZERO_MIN_LOD`).
#[inline]
pub(crate) fn hw_min_lod_covers_with(supported: bool, mips: (u32, u32), min_lod: f32) -> bool {
    supported && mips.1 > 0 && min_lod.is_finite()
}

pub(crate) fn texture_buffer_bpe(fmt: MTLPixelFormat) -> u64 {
    if fmt == MTLPixelFormat::Invalid {
        return 0;
    }
    match fmt.0 {
        120 | 121 | 122 => 12u64, // Metal 4.1 Apple10+ MTLPixelFormatRGB32{Uint,Sint,Float}
        95..=99 => 6u64,          // Metal 4.1 Apple10+ MTLPixelFormatRGB16*
        45..=48 => 3u64,          // Metal 4.1 Apple10+ MTLPixelFormatRGB8*
        _ => crate::format::TABLE.iter().find(|f| f.mtl == fmt).map(|f| f.bytes).unwrap_or(0) as u64,
    }
}

impl Drop for Resource {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        super::dispatch_snapshot::forget_resource(self);
        let uav_key = self.uav_tracked_key.load(Ordering::Relaxed);
        if uav_key != 0 {
            super::descriptor::forget_uav_resource(uav_key);
        }
        super::descriptor::forget_uav_resource(self as *const Resource as usize);
        let rk = self.registered_key.load(Ordering::Relaxed);
        let pviews = self.pooled_views.get_mut().unwrap();
        let pbviews = self.pooled_buffer_views.get_mut().unwrap();
        let mut retired_slots = Vec::with_capacity(pviews.len() + pbviews.len());
        for pv in pviews.values() {
            retired_slots.push(pv.slot);
        }
        for pv in pbviews.values() {
            retired_slots.push(pv.slot);
        }
        if rk != 0 {
            let views = self.views.get_mut().unwrap();
            let bviews = self.buffer_views.get_mut().unwrap();
            let mut reg = res_registry().write().unwrap();
            if super::linear::track_bindings() {
                reg.linear.remove(&rk);
            }
            if self.gpu_va != 0 {
                reg.remove_buffer(self.gpu_va, rk);
            }
            if let Backing::Texture(t) = &self.backing {
                reg.remove_tex_id(mtl_tex_id(t));
            }
            for tv in views.values() {
                reg.remove_tex_id(mtl_tex_id(tv));
            }
            for tv in bviews.values() {
                reg.remove_tex_id(mtl_tex_id(tv));
            }
            for pv in pviews.values() {
                reg.remove_tex_id(pv.id);
            }
            for pv in pbviews.values() {
                reg.remove_tex_id(pv.id);
            }
        }
        if let Some(native) = self.native.take() {
            native.retire(
                self.views.get_mut().unwrap().values().chain(self.buffer_views.get_mut().unwrap().values()),
                &mut retired_slots,
            );
            self.explicit_resident = false; // The last native lease removes residency.
        }
        if !retired_slots.is_empty() {
            super::view_pool::retire_slots(retired_slots);
        }
        if self.gpu_va != 0 {
            let retired = crate::rt::accel::evict_range(self.gpu_va, self.desc.Width);
            if !retired.is_empty() {
                super::queue::defer_release_all(retired);
            }
        }
        if let Some(h) = &self.placed_in {
            if self.placed_uid != 0 {
                let cur_epoch = super::queue::submit_epoch();
                let mut tr = h.placed_spans.lock().unwrap();
                tr.ever_retired = true;
                tr.live.retain(|&(uid, _, _, _)| uid != self.placed_uid);
                let (lo, hi) = self.placed_span;
                if lo < hi {
                    tr.retired.push((lo, hi, cur_epoch));
                }
                if tr.retired.len() > 256 {
                    tr.retired.retain(|&(_, _, ep)| ep.saturating_add(4) >= cur_epoch);
                }
            }
            if self.explicit_resident {
                if let Some(d) = super::device() {
                    d.remove_resident(self.allocation());
                }
            }
            return;
        }
        if self.committed_bytes != 0 {
            match &self.backing {
                Backing::Buffer(_) => super::device::note_cbuf_free(self.committed_bytes),
                Backing::Texture(_) => super::device::note_ctex_free(self.committed_bytes),
            }
        }
        if self.explicit_resident {
            if let Some(d) = super::device() {
                d.remove_resident(self.allocation());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Brute-force reference matching the exact `push_buffer_span` contract
    /// (without the single-buffer fast path) for differential verification.
    fn push_buffer_span_ref(
        reg: &ResRegistry,
        va: u64,
        byte_len: u64,
        out: &mut Vec<usize>,
        spans: &mut Vec<SubRange>,
    ) -> bool {
        let mut eff_hi = 0u64;
        let mut found = false;
        for b in &reg.buffers {
            if b.start <= va && va < b.end {
                found = true;
                let hi = if byte_len == 0 || (b.end - b.start) > u32::MAX as u64 {
                    b.end
                } else {
                    va.saturating_add(byte_len).min(b.end)
                };
                eff_hi = eff_hi.max(hi);
            }
        }
        if !found {
            return false;
        }
        for b in &reg.buffers {
            if va < b.end && b.start < eff_hi {
                if !out.contains(&b.key) {
                    out.push(b.key);
                }
                push_subrange(
                    spans,
                    SubRange {
                        r: b.key,
                        lo: va.max(b.start),
                        hi: eff_hi.min(b.end),
                    },
                );
            }
        }
        true
    }

    fn assert_span_matches_ref(reg: &ResRegistry, va: u64, byte_len: u64, seed_out: &[usize], seed_spans: &[SubRange]) {
        let mut out_fast = seed_out.to_vec();
        let mut spans_fast = seed_spans.to_vec();
        let ok_fast = reg.push_buffer_span(va, byte_len, &mut out_fast, &mut spans_fast);

        let mut out_ref = seed_out.to_vec();
        let mut spans_ref = seed_spans.to_vec();
        let ok_ref = push_buffer_span_ref(reg, va, byte_len, &mut out_ref, &mut spans_ref);

        assert_eq!(ok_fast, ok_ref, "match status mismatch at va={va:#x} len={byte_len:#x}");
        out_fast.sort_unstable();
        out_ref.sort_unstable();
        assert_eq!(out_fast, out_ref, "keys mismatch at va={va:#x} len={byte_len:#x}");
        spans_fast.sort_unstable_by_key(|s| (s.r, s.lo, s.hi));
        spans_ref.sort_unstable_by_key(|s| (s.r, s.lo, s.hi));
        assert_eq!(spans_fast, spans_ref, "spans mismatch at va={va:#x} len={byte_len:#x}");
    }

    #[test]
    fn push_buffer_span_fast_and_aliasing_paths_match_reference() {
        let mut reg = ResRegistry::default();
        // Disjoint non-aliasing buffers (fast path).
        reg.insert_buffer(0x1000, 0x2000, 1);
        reg.insert_buffer(0x2000, 0x3000, 2);
        // Overlapping/aliasing placed buffers:
        //   b3: [0x4000, 0x5000) key=3
        //   b4: [0x4000, 0x4400) key=4  (same start -> match_count > 1 at 0x4100)
        //   b5: [0x4600, 0x4c00) key=5  (starts strictly after va=0x4500 inside eff_hi=0x4900)
        //   b6: [0x4900, 0x4f00) key=6  (starts exactly at eff_hi=0x4900 -> excluded for [0x4500, 0x4900))
        reg.insert_buffer(0x4000, 0x5000, 3);
        reg.insert_buffer(0x4000, 0x4400, 4);
        reg.insert_buffer(0x4600, 0x4c00, 5);
        reg.insert_buffer(0x4900, 0x4f00, 6);

        // 1) Misses (before first, gap between 0x3000 and 0x4000, after last).
        assert_span_matches_ref(&reg, 0x0800, 0x100, &[], &[]);
        assert_span_matches_ref(&reg, 0x3500, 0x100, &[], &[]);
        assert_span_matches_ref(&reg, 0x6000, 0x100, &[], &[]);

        // 2) Single-buffer fast path: bounded, unbounded (byte_len == 0), clamped to end,
        //    adjacent next buffer starting right at eff_hi (0x2000), and coalescing with existing spans.
        assert_span_matches_ref(&reg, 0x1100, 0x200, &[], &[]);
        assert_span_matches_ref(&reg, 0x1100, 0, &[], &[]);
        assert_span_matches_ref(&reg, 0x1f00, 0x500, &[], &[]);
        assert_span_matches_ref(
            &reg,
            0x1200,
            0x300,
            &[1],
            &[SubRange { r: 1, lo: 0x1000, hi: 0x1200 }],
        );
        assert_span_matches_ref(&reg, 0x2000, 0x1000, &[], &[]);

        // 3) Aliasing placed buffers with match_count > 1 at va (b3 + b4).
        assert_span_matches_ref(&reg, 0x4100, 0x100, &[], &[]);
        assert_span_matches_ref(&reg, 0x4100, 0, &[], &[]);

        // 4) Single match at va=0x4500 (only b3 contains 0x4500), with b5 starting at
        //    va < 0x4600 < eff_hi: must fall back to slow path and include both b3 and b5,
        //    while excluding b6 starting at == eff_hi (0x4900).
        let mut out = Vec::new();
        let mut spans = Vec::new();
        assert!(reg.push_buffer_span(0x4500, 0x400, &mut out, &mut spans));
        out.sort_unstable();
        spans.sort_unstable_by_key(|s| (s.r, s.lo, s.hi));
        assert_eq!(out, vec![3, 5]);
        assert_eq!(
            spans,
            vec![
                SubRange { r: 3, lo: 0x4500, hi: 0x4900 },
                SubRange { r: 5, lo: 0x4600, hi: 0x4900 },
            ]
        );
        assert_span_matches_ref(&reg, 0x4500, 0x400, &[], &[]);
        // Tighter span [0x4500, 0x4600) stops right at b5.start -> fast path, only b3.
        assert_span_matches_ref(&reg, 0x4500, 0x100, &[], &[]);
        // Wider span [0x4500, 0x4a00) reaches into b6 -> includes b3, b5, b6.
        assert_span_matches_ref(&reg, 0x4500, 0x500, &[], &[]);
        // Unbounded root VA at 0x4500 -> covers [0x4500, 0x5000) -> includes b3, b5, b6.
        assert_span_matches_ref(&reg, 0x4500, 0, &[], &[]);
    }

    #[test]
    fn tex_id_lookup_with_u64_mix_hasher() {
        let mut reg = ResRegistry::default();
        let ids: [u64; 6] = [
            1,
            2,
            0x100,
            0x200,
            0x0001_0000_0000_0000,
            0xDEAD_BEEF_CAFE_0040,
        ];
        for (i, &id) in ids.iter().enumerate() {
            reg.insert_tex_id(id, i + 10);
        }
        for (i, &id) in ids.iter().enumerate() {
            assert_eq!(reg.lookup_texture_id(id), Some(i + 10));
        }
        assert_eq!(reg.lookup_texture_id(0x9999), None);
        reg.remove_tex_id(ids[2]);
        assert_eq!(reg.lookup_texture_id(ids[2]), None);
        assert_eq!(reg.lookup_texture_id(ids[3]), Some(13));
    }

    #[test]
    fn buf_va_cache_hits_disjoint_and_invalidates_on_alias_or_remove() {
        let mut reg = ResRegistry::default();
        reg.insert_buffer(0x10_0000, 0x12_0000, 101);
        reg.insert_buffer(0x20_0000, 0x24_0000, 202);

        // Prime cache and verify repeated hits across distinct offsets inside the same buffer.
        let mut out = Vec::new();
        let mut spans = Vec::new();
        assert!(reg.push_buffer_va(0x10_0100, &mut out));
        assert_eq!(out, vec![101]);
        out.clear();
        assert!(reg.push_buffer_span(0x11_F000, 0x2000, &mut out, &mut spans));
        assert_eq!(out, vec![101]);
        assert_eq!(spans, vec![SubRange { r: 101, lo: 0x11_F000, hi: 0x12_0000 }]);

        // Inserting an overlapping placed buffer MUST invalidate the cached disjoint entry.
        reg.insert_buffer(0x11_0000, 0x11_8000, 303);
        out.clear();
        spans.clear();
        assert!(reg.push_buffer_va(0x11_1000, &mut out));
        out.sort_unstable();
        assert_eq!(out, vec![101, 303]);
        out.clear();
        assert!(reg.push_buffer_span(0x10_8000, 0xA000, &mut out, &mut spans));
        out.sort_unstable();
        assert_eq!(out, vec![101, 303]);

        // Removing buffer 202 MUST invalidate its cached entry immediately.
        out.clear();
        assert!(reg.push_buffer_va(0x21_0000, &mut out));
        assert_eq!(out, vec![202]);
        reg.remove_buffer(0x20_0000, 202);
        out.clear();
        assert!(!reg.push_buffer_va(0x21_0000, &mut out));
        assert!(out.is_empty());
    }

    #[test]
    fn buf_va_cache_per_cmdlist_invalidation_on_recreate_same_va_and_aliasing() {
        let mut reg = ResRegistry::default();
        let mut cache_a = BufVaCache::new();
        let mut cache_b = BufVaCache::new();
        reg.insert_buffer(0x10_0000, 0x12_0000, 101);
        reg.insert_buffer(0x20_0000, 0x24_0000, 202);

        let mut out = Vec::new();
        let mut spans = Vec::new();

        // Prime both per-command-list caches (tests `last` MRU hit, `page` table hit, and `mru[4]`).
        assert!(reg.push_buffer_va_cached(&mut cache_a, 0x10_0040, &mut out));
        assert_eq!(out, vec![101]);
        assert!(reg.push_buffer_va_cached(&mut cache_a, 0x10_0800, &mut out));
        assert_eq!(out, vec![101], "duplicate key should dedup via out.last() fast check");
        out.clear();
        assert!(reg.push_buffer_span_cached(&mut cache_a, 0x11_F000, 0x2000, &mut out, &mut spans));
        assert_eq!(out, vec![101]);
        assert_eq!(spans, vec![SubRange { r: 101, lo: 0x11_F000, hi: 0x12_0000 }]);

        out.clear();
        assert!(reg.push_buffer_va_cached(&mut cache_b, 0x20_0100, &mut out));
        assert_eq!(out, vec![202]);

        // Destroy resource 101 and recreate a DIFFERENT resource 909 at the EXACT same VA range.
        // Both `last` and `page`/`mru` entries in `cache_a` MUST invalidate via `buf_gen`.
        reg.remove_buffer(0x10_0000, 101);
        reg.insert_buffer(0x10_0000, 0x12_0000, 909);
        out.clear();
        spans.clear();
        assert!(reg.push_buffer_va_cached(&mut cache_a, 0x10_0040, &mut out));
        assert_eq!(out, vec![909], "recreated resource at identical VA must not return stale key 101");
        out.clear();
        assert!(reg.push_buffer_span_cached(&mut cache_a, 0x10_1000, 0x400, &mut out, &mut spans));
        assert_eq!(out, vec![909]);
        assert_eq!(spans, vec![SubRange { r: 909, lo: 0x10_1000, hi: 0x10_1400 }]);

        // Insert an overlapping/aliasing placed buffer inside [0x20_0000, 0x24_0000).
        // `cache_b` (primed with disjoint 202) MUST invalidate and return BOTH 202 and 404.
        reg.insert_buffer(0x20_0000, 0x22_0000, 404);
        out.clear();
        spans.clear();
        assert!(reg.push_buffer_va_cached(&mut cache_b, 0x20_0100, &mut out));
        out.sort_unstable();
        assert_eq!(out, vec![202, 404]);
        out.clear();
        assert!(reg.push_buffer_span_cached(&mut cache_b, 0x21_8000, 0x1_0000, &mut out, &mut spans));
        out.sort_unstable();
        spans.sort_unstable_by_key(|s| (s.r, s.lo, s.hi));
        assert_eq!(out, vec![202, 404]);
        assert_eq!(
            spans,
            vec![
                SubRange { r: 202, lo: 0x21_8000, hi: 0x22_8000 },
                SubRange { r: 404, lo: 0x21_8000, hi: 0x22_0000 },
            ]
        );

        // Removing the aliasing resource restores single-buffer disjoint caching for 202.
        reg.remove_buffer(0x20_0000, 404);
        out.clear();
        assert!(reg.push_buffer_va_cached(&mut cache_b, 0x20_0100, &mut out));
        assert_eq!(out, vec![202]);
    }

    #[test]
    fn buf_va_hot_array_and_tex_id_cache_isolate_buf_and_tex_gens() {
        let mut reg = ResRegistry::default();
        let mut va_cache = BufVaCache::new();
        let mut tex_cache = TexIdCache::new();

        // Insert 4 distinct mega-buffers (16 MiB each) and prime `va_cache`.
        for i in 0..4u64 {
            let base = 0x1_0000_0000 + i * 0x0200_0000;
            reg.insert_buffer(base, base + 0x0100_0000, (i as usize + 1) * 100);
        }
        reg.insert_tex_id(0xAAA1, 701);
        reg.insert_tex_id(0xAAA2, 702);

        let mut out = Vec::new();
        for i in 0..4u64 {
            let base = 0x1_0000_0000 + i * 0x0200_0000;
            out.clear();
            assert!(reg.push_buffer_va_cached(&mut va_cache, base + 0x100, &mut out));
            assert_eq!(out, vec![(i as usize + 1) * 100]);
        }
        assert_eq!(reg.lookup_texture_id_cached(&mut tex_cache, 0xAAA1), Some(701));
        assert_eq!(reg.lookup_texture_id_cached(&mut tex_cache, 0xAAA2), Some(702));

        let bg = reg.buf_gen;
        let tg = reg.tex_gen;

        // Every one of the 4 mega-buffers must hit lock-free at completely different
        // offsets (> 1 MiB away, distinct 16 KiB pages!) via `BufVaCache::mru` and
        // promote into `page[]` for O(1) follow-up hits.
        for i in 0..4u64 {
            let base = 0x1_0000_0000 + i * 0x0200_0000;
            let hit = va_cache.lookup(bg, base + 0x0080_1234);
            assert_eq!(hit, Some((base, base + 0x0100_0000, (i as usize + 1) * 100)));
        }

        // Adding a texture bumps `tex_gen` but leaves `buf_gen` intact (and vice versa).
        reg.insert_tex_id(0xAAA3, 703);
        assert_eq!(reg.buf_gen, bg, "texture insertion must not invalidate buf_gen");
        assert_ne!(reg.tex_gen, tg, "texture insertion must bump tex_gen");
        assert_eq!(tex_cache.lookup(reg.tex_gen, 0xAAA1), None, "old tex_gen must miss TexIdCache");
        assert!(
            va_cache.lookup(reg.buf_gen, 0x1_0000_0000 + 0x0040_0000).is_some(),
            "BufVaCache must remain hot across texture streaming"
        );

        let tg2 = reg.tex_gen;
        assert_eq!(reg.lookup_texture_id_cached(&mut tex_cache, 0xAAA1), Some(701));
        assert_eq!(tex_cache.lookup(tg2, 0xAAA1), Some(701));
        reg.insert_buffer(0x9_0000_0000, 0x9_0010_0000, 999);
        assert_eq!(reg.tex_gen, tg2, "buffer insertion must not invalidate tex_gen");
        assert_eq!(
            tex_cache.lookup(reg.tex_gen, 0xAAA1),
            Some(701),
            "TexIdCache must remain hot across buffer allocations"
        );
    }

    #[test]
    fn single_level_texture1d_uses_a_row_for_both_shader_producers() {
        for (layers, ty) in [(1, MTLTextureType::Type2D), (2, MTLTextureType::Type2DArray)] {
            let d = ResourceDesc {
                Dimension: dim::TEXTURE1D,
                Width: 8,
                Height: 1,
                DepthOrArraySize: layers,
                MipLevels: 1,
                Format: 41,
                SampleCount: 1,
                ..Default::default()
            };
            let (td, _) = texture_descriptor(&d, MTLTextureUsage::empty()).unwrap();
            assert_eq!(td.textureType(), ty);
            assert_eq!((td.width(), td.height(), td.arrayLength()), (8, 1, usize::from(layers)));
        }
    }

    #[test]
    fn paired_cast_usage_is_limited_to_native_typeless_uavs() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 1,
            DepthOrArraySize: 1,
            SampleCount: 1,
            MipLevels: 1,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let casts = |d: ResourceDesc| {
            let (td, _) = texture_descriptor(&d, MTLTextureUsage::empty()).unwrap();
            td.usage().contains(MTLTextureUsage::PixelFormatView)
        };
        let native = crate::metal::native::enabled();
        for format in [15, 33, 48] {
            let d = ResourceDesc { Format: format, ..d };
            assert_eq!(casts(d), native);
            assert_eq!(casts(ResourceDesc { Dimension: dim::TEXTURE3D, DepthOrArraySize: 3, ..d }), native);
            assert!(!casts(ResourceDesc { Flags: 0, ..d }));
            assert!(!casts(ResourceDesc { Dimension: dim::TEXTURE1D, ..d }));
            assert!(!casts(ResourceDesc { DepthOrArraySize: 2, ..d }));
        }
        for format in [16, 17, 26, 34, 35, 36, 39, 49, 50] {
            assert!(!casts(ResourceDesc { Format: format, ..d }));
        }
    }

    #[test]
    fn rejects_invalid_texture1d_descriptors_before_metal() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE1D,
            Width: 8,
            Height: 1,
            DepthOrArraySize: 1,
            Format: 41,
            SampleCount: 1,
            ..Default::default()
        };
        for invalid in [
            ResourceDesc { Width: 0, ..d },
            ResourceDesc { Width: 16385, ..d },
            ResourceDesc { Height: 2, ..d },
            ResourceDesc { DepthOrArraySize: 0, ..d },
            ResourceDesc { DepthOrArraySize: 2049, ..d },
            ResourceDesc { MipLevels: 5, ..d },
            ResourceDesc { SampleCount: 0, ..d },
            ResourceDesc { SampleCount: 2, ..d },
            ResourceDesc { SampleQuality: 1, ..d },
        ] {
            assert!(matches!(
                texture_descriptor(&invalid, MTLTextureUsage::empty()),
                Err(CreateError::InvalidArg(_))
            ), "{invalid:?}");
        }
    }

    #[test]
    fn placed_texture_residency_policy_and_heap_lifetime() {
        use crate::metal::heap::Heap;
        use crate::types::{dim, heap_type, resource_flags, HeapDesc, HeapProperties, ResourceDesc};
        use std::sync::Arc;

        let Some(dev) = crate::metal::device() else {
            return;
        };
        dev.commit_residency();

        let make_heap = |label: &str| {
            Arc::new(
                Heap::new(
                    &HeapDesc {
                        SizeInBytes: 4 << 20,
                        Properties: HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
                        Alignment: DEFAULT_ALIGNMENT,
                        Flags: 0,
                    },
                    label,
                )
                .unwrap(),
            )
        };
        let tex_desc = |flags: u32| ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 2,
            Format: 28, // DXGI_FORMAT_R8G8B8A8_UNORM
            SampleCount: 1,
            Flags: flags,
            ..Default::default()
        };

        let heap = make_heap("res-policy-heap");
        let heap_alloc = ProtocolObject::from_ref(&*heap.heap).retain();
        dev.commit_residency();
        assert!(
            dev.residency.containsAllocation(&*heap_alloc),
            "parent MTLHeap must be registered in Device::residency"
        );

        // 1. Only the shader validator requires the SRV's own registration.
        let diagnostic = dev.shader_validation;
        let adds_before = super::super::encstats::c::res_add.load(Ordering::Relaxed);
        let placed_srv = Resource::new_placed_default(&heap, 0, &tex_desc(0), "placed-srv").unwrap();
        assert_eq!(placed_srv.explicit_resident, diagnostic);
        dev.commit_residency();
        assert_eq!(
            super::super::encstats::c::res_add.load(Ordering::Relaxed),
            adds_before + u64::from(diagnostic && super::super::encstats::active())
        );
        assert_eq!(dev.residency.containsAllocation(placed_srv.allocation()), diagnostic);
        let srv_alloc = placed_srv.allocation().retain();

        // 2. The same rule applies to UAV-only textures.
        let placed_uav = Resource::new_placed_default(
            &heap,
            256 << 10,
            &tex_desc(resource_flags::ALLOW_UNORDERED_ACCESS),
            "placed-uav",
        )
        .unwrap();
        assert_eq!(placed_uav.explicit_resident, diagnostic);
        dev.commit_residency();
        assert_eq!(dev.residency.containsAllocation(placed_uav.allocation()), diagnostic);
        let uav_alloc = placed_uav.allocation().retain();

        // 3. Placed RT, placed DSV, and extra_usage=RenderTarget textures MUST be explicitly resident.
        let placed_rt = Resource::new_placed_default(
            &heap,
            512 << 10,
            &tex_desc(resource_flags::ALLOW_RENDER_TARGET),
            "placed-rt",
        )
        .unwrap();
        let placed_dsv = Resource::new_placed_default(
            &heap,
            1024 << 10,
            &ResourceDesc {
                Format: 40, // DXGI_FORMAT_D32_FLOAT
                ..tex_desc(resource_flags::ALLOW_DEPTH_STENCIL)
            },
            "placed-dsv",
        )
        .unwrap();
        let placed_extra_rt = Resource::new_placed(
            &heap,
            1536 << 10,
            &tex_desc(0),
            MTLTextureUsage::RenderTarget,
            "placed-extra-rt",
        )
        .unwrap();
        assert!(placed_rt.explicit_resident);
        assert!(placed_dsv.explicit_resident);
        assert!(placed_extra_rt.explicit_resident);
        dev.commit_residency();
        assert!(dev.residency.containsAllocation(placed_rt.allocation()));
        assert!(dev.residency.containsAllocation(placed_dsv.allocation()));
        assert!(dev.residency.containsAllocation(placed_extra_rt.allocation()));

        let rt_alloc = placed_rt.allocation().retain();
        let dsv_alloc = placed_dsv.allocation().retain();
        let extra_alloc = placed_extra_rt.allocation().retain();
        drop(placed_rt);
        drop(placed_dsv);
        drop(placed_extra_rt);
        drop(placed_uav);
        dev.commit_residency();
        assert!(!dev.residency.containsAllocation(&*rt_alloc));
        assert!(!dev.residency.containsAllocation(&*dsv_alloc));
        assert!(!dev.residency.containsAllocation(&*extra_alloc));
        assert!(!dev.residency.containsAllocation(&*uav_alloc));
        assert_eq!(dev.residency.containsAllocation(&*srv_alloc), diagnostic);

        // 4. Heap lifetime invariant: dropping the caller's `Arc<Heap>` while `placed_srv`
        //    is still alive MUST keep the parent `MTLHeap` alive and resident until `placed_srv` drops.
        drop(heap);
        dev.commit_residency();
        assert!(
            dev.residency.containsAllocation(&*heap_alloc),
            "parent MTLHeap must remain resident while placed SRV texture is alive"
        );
        drop(placed_srv);
        dev.commit_residency();
        assert!(!dev.residency.containsAllocation(&*srv_alloc));
        assert!(
            !dev.residency.containsAllocation(&*heap_alloc),
            "parent MTLHeap must be removed from residency once last placed resource drops"
        );
    }

    #[test]
    fn gpu_placed_non_attachment_textures_work_via_parent_heap_residency() {
        use crate::layout::PlacedFootprint;
        use crate::metal::cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView};
        use crate::metal::heap::Heap;
        use crate::metal::queue::{ListType, Queue};
        use crate::types::{dim, heap_type, resource_flags, HeapDesc, HeapProperties, ResourceDesc};
        use std::sync::Arc;

        let Some(dev) = crate::metal::device() else {
            return;
        };
        let q = Queue::new(ListType::Direct, "placed-residency-gpu").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();

        let make_heap = |label: &str| {
            Arc::new(
                Heap::new(
                    &HeapDesc {
                        SizeInBytes: 4 << 20,
                        Properties: HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
                        Alignment: DEFAULT_ALIGNMENT,
                        Flags: 0,
                    },
                    label,
                )
                .unwrap(),
            )
        };

        let heap_a = make_heap("placed-gpu-a");
        let heap_b = make_heap("placed-gpu-b");
        let tex_desc = |flags: u32, samples: u32| ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 16,
            Height: 16,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 28, // DXGI_FORMAT_R8G8B8A8_UNORM
            SampleCount: samples,
            Flags: flags,
            ..Default::default()
        };

        // Placed SRV-only textures (`Flags == 0`, NOT explicitly in `Device::residency`),
        // plus a placed UAV-only texture (`ALLOW_UNORDERED_ACCESS`),
        // plus a placed MSAA RT resolved into a placed `Flags == 0` texture.
        let src_srv = Resource::new_placed_default(&heap_a, 0, &tex_desc(0, 1), "placed-src-srv").unwrap();
        let mid_srv = Resource::new_placed_default(&heap_b, 0, &tex_desc(0, 1), "placed-mid-srv").unwrap();
        let dst_uav = Resource::new_placed_default(
            &heap_a,
            256 << 10,
            &tex_desc(resource_flags::ALLOW_UNORDERED_ACCESS, 1),
            "placed-dst-uav",
        )
        .unwrap();
        let msaa_rt = Resource::new_placed_default(
            &heap_a,
            512 << 10,
            &ResourceDesc {
                Alignment: SMALL_MSAA_ALIGNMENT,
                ..tex_desc(resource_flags::ALLOW_RENDER_TARGET, 4)
            },
            "placed-msaa-rt",
        )
        .unwrap();
        let resolve_dst = Resource::new_placed_default(&heap_b, 256 << 10, &tex_desc(0, 1), "placed-resolve-dst").unwrap();

        assert_eq!(src_srv.explicit_resident, dev.shader_validation);
        assert_eq!(mid_srv.explicit_resident, dev.shader_validation);
        assert_eq!(dst_uav.explicit_resident, dev.shader_validation);
        assert!(msaa_rt.explicit_resident);
        assert_eq!(resolve_dst.explicit_resident, dev.shader_validation);

        // Drop external `heap_b` handle immediately: `mid_srv` and `resolve_dst` must
        // keep `heap_b` alive and resident via `placed_in`.
        drop(heap_b);

        // Upload buffer (row_pitch = 256 bytes, 16 rows) and readback buffers.
        let buf_desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 256 * 16,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let upload = Resource::new_committed_default(
            &buf_desc,
            &HeapProperties { Type: heap_type::UPLOAD, ..Default::default() },
            "placed-upload",
        )
        .unwrap();
        let readback_cs = Resource::new_committed_default(
            &buf_desc,
            &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
            "placed-rb-cs",
        )
        .unwrap();
        let readback_resolve = Resource::new_committed_default(
            &buf_desc,
            &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
            "placed-rb-resolve",
        )
        .unwrap();
        unsafe {
            let p = upload.cpu_ptr().unwrap();
            for y in 0..16usize {
                for x in 0..16usize {
                    let off = y * 256 + x * 4;
                    *p.add(off) = (x as u8).wrapping_mul(10);
                    *p.add(off + 1) = (y as u8).wrapping_mul(12);
                    *p.add(off + 2) = 0x55;
                    *p.add(off + 3) = 0xFF;
                }
            }
        }

        let fp = PlacedFootprint {
            offset: 0,
            format: 28,
            width: 16,
            height: 16,
            depth: 1,
            row_pitch: 256,
            _pad: 0,
        };

        // Step 1: upload -> placed `src_srv` -> placed `mid_srv` (on externally-dropped `heap_b`),
        // plus clear placed MSAA RT and resolve into placed `Flags == 0` `resolve_dst` -> readback.
        list.begin(&alloc).unwrap();
        list.copy_texture_region(
            CopyLoc::Subresource(&src_srv, 0),
            [0, 0, 0],
            CopyLoc::Footprint(&upload, fp),
            None,
        )
        .unwrap();
        list.copy_resource(&mid_srv, &src_srv).unwrap();
        let msaa_rtv = TargetView::rtv(&msaa_rt, None).unwrap();
        unsafe {
            list.clear_rtv(&msaa_rtv, [0.25, 0.5, 0.75, 1.0], &[]).unwrap();
        }
        list.resolve_subresource(&resolve_dst, 0, &msaa_rt, 0, 28).unwrap();
        list.copy_texture_region(
            CopyLoc::Footprint(&readback_resolve, fp),
            [0, 0, 0],
            CopyLoc::Subresource(&resolve_dst, 0),
            None,
        )
        .unwrap();
        list.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut list]);
        q.wait_idle();

        // Step 2: bindless compute shader sampling `mid_srv` (via a non-identity sRGB view
        // AND base `gpuResourceID`) and writing into placed UAV-only `dst_uav`.
        let msl = r#"
#include <metal_stdlib>
using namespace metal;
struct BindArgs {
    texture2d<float, access::read> src_base;
    texture2d<float, access::read> src_view;
    texture2d<float, access::write> dst_uav;
};
kernel void copy_placed_srv_to_uav(
    constant BindArgs& args [[buffer(0)]],
    uint2 gid [[thread_position_in_grid]])
{
    if (gid.x >= 16u || gid.y >= 16u) return;
    float4 a = args.src_base.read(gid);
    float4 b = args.src_view.read(gid);
    // Use both base texture and view, preserving exact RGBA8 round-trip in R/G/B/A.
    float4 out = float4(a.r, a.g, (b.b > 0.0f ? 1.0f : 0.0f), a.a);
    args.dst_uav.write(out, gid);
}
"#;
        let lib = super::super::pipeline::library_from_source("placed_srv_uav_test", msl).unwrap();
        let pso = super::super::pipeline::compute_pipeline_from_function(&lib, "copy_placed_srv_to_uav").unwrap();
        let src_view = mid_srv
            .texture_view(MTLPixelFormat::RGBA8Unorm_sRGB, MTLTextureType::Type2D, (0, 1), (0, 1))
            .unwrap();
        let args_buf = dev
            .dev
            .newBufferWithLength_options(64, MTLResourceOptions::StorageModeShared)
            .unwrap();
        dev.add_resident(ProtocolObject::from_ref(&*args_buf));
        unsafe {
            let p = args_buf.contents().as_ptr() as *mut u64;
            *p.add(0) = mtl_tex_id(mid_srv.texture().unwrap());
            *p.add(1) = mtl_tex_id(&src_view);
            *p.add(2) = mtl_tex_id(dst_uav.texture().unwrap());
        }

        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setMaxBufferBindCount(1);
        let at = dev.dev.newArgumentTableWithDescriptor_error(&atd).unwrap();
        let cb_alloc = dev.dev.newCommandAllocator().unwrap();
        let cb = dev.dev.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&cb_alloc);
        let enc = cb.computeCommandEncoder().unwrap();
        unsafe {
            enc.setComputePipelineState(&pso);
            at.setAddress_atIndex(args_buf.gpuAddress(), 0);
            enc.setArgumentTable(Some(&at));
            enc.dispatchThreads_threadsPerThreadgroup(
                MTLSize { width: 16, height: 16, depth: 1 },
                MTLSize { width: 8, height: 8, depth: 1 },
            );
        }
        enc.endEncoding();
        cb.endCommandBuffer();

        dev.with_committed_residency(|| {
            let mut ptr = std::ptr::NonNull::from(&*cb);
            unsafe {
                q.q.commit_count(std::ptr::NonNull::from(&mut ptr), 1);
            }
        });
        q.wait_idle();

        // Read back `dst_uav` via `CommandList`.
        alloc.reset();
        list.begin(&alloc).unwrap();
        list.copy_texture_region(
            CopyLoc::Footprint(&readback_cs, fp),
            [0, 0, 0],
            CopyLoc::Subresource(&dst_uav, 0),
            None,
        )
        .unwrap();
        list.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut list]);
        q.wait_idle();

        dev.remove_resident(ProtocolObject::from_ref(&*args_buf));
        dev.commit_residency();

        // Verify compute shader readback from placed SRV + view -> placed UAV.
        unsafe {
            let p = readback_cs.cpu_ptr().unwrap();
            for y in 0..16usize {
                for x in 0..16usize {
                    let off = y * 256 + x * 4;
                    let r = *p.add(off);
                    let g = *p.add(off + 1);
                    let b = *p.add(off + 2);
                    let a = *p.add(off + 3);
                    assert_eq!(r, (x as u8).wrapping_mul(10), "cs R mismatch at ({x},{y})");
                    assert_eq!(g, (y as u8).wrapping_mul(12), "cs G mismatch at ({x},{y})");
                    assert_eq!(b, 0xFF, "cs B mismatch (view read) at ({x},{y})");
                    assert_eq!(a, 0xFF, "cs A mismatch at ({x},{y})");
                }
            }
        }

        // Verify MSAA resolve into placed `Flags == 0` non-RT destination texture.
        unsafe {
            let p = readback_resolve.cpu_ptr().unwrap();
            let r = *p.add(0);
            let g = *p.add(1);
            let b = *p.add(2);
            let a = *p.add(3);
            assert!((r as i32 - 64).abs() <= 2, "resolve R={r}");
            assert!((g as i32 - 128).abs() <= 2, "resolve G={g}");
            assert!((b as i32 - 191).abs() <= 2, "resolve B={b}");
            assert_eq!(a, 255, "resolve A={a}");
        }
    }

    #[test]
    fn gpu_placed_uav_and_srv_textures_work_with_metalfx_temporal() {
        use crate::layout::PlacedFootprint;
        use crate::metal::cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView};
        use crate::metal::heap::Heap;
        use crate::metal::metalfx::TemporalUpscaleParams;
        use crate::metal::queue::{ListType, Queue};
        use crate::types::{dim, heap_type, resource_flags, HeapDesc, HeapProperties, ResourceDesc};
        use std::sync::Arc;

        if crate::metal::device().is_none() || !super::super::metalfx::is_temporal_available() {
            return;
        }
        let q = Queue::new(ListType::Direct, "placed-mfx-gpu").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();

        let heap = Arc::new(
            Heap::new(
                &HeapDesc {
                    SizeInBytes: 16 << 20,
                    Properties: HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
                    Alignment: DEFAULT_ALIGNMENT,
                    Flags: 0,
                },
                "placed-mfx-heap",
            )
            .unwrap(),
        );
        let mk_placed = |off: u64, w: u64, h: u32, fmt: u32, flags: u32, name: &str| {
            Resource::new_placed_default(
                &heap,
                off,
                &ResourceDesc {
                    Dimension: dim::TEXTURE2D,
                    Width: w,
                    Height: h,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: fmt,
                    SampleCount: 1,
                    Flags: flags,
                    ..Default::default()
                },
                name,
            )
            .unwrap()
        };
        // DXGI formats: RGBA16_FLOAT=10, D32_FLOAT=40, RG16_FLOAT=34, R8_UNORM=61.
        let color = mk_placed(0, 64, 64, 10, resource_flags::ALLOW_RENDER_TARGET, "mfx-p-color");
        let depth = mk_placed(1 << 20, 64, 64, 40, resource_flags::ALLOW_DEPTH_STENCIL, "mfx-p-depth");
        let motion = mk_placed(2 << 20, 64, 64, 34, resource_flags::ALLOW_RENDER_TARGET, "mfx-p-motion");
        // Non-attachment placed SRV-only reactive mask (`Flags == 0`) & UAV-only output (`ALLOW_UNORDERED_ACCESS`):
        let reactive_srv = mk_placed(3 << 20, 64, 64, 61, 0, "mfx-p-reactive-srv");
        let out_uav = mk_placed(4 << 20, 128, 128, 10, resource_flags::ALLOW_UNORDERED_ACCESS, "mfx-p-out-uav");
        assert!(color.explicit_resident);
        assert!(depth.explicit_resident);
        assert!(motion.explicit_resident);
        assert_eq!(reactive_srv.explicit_resident, super::super::device::shader_validation_enabled());
        assert_eq!(out_uav.explicit_resident, super::super::device::shader_validation_enabled());

        let rb = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 1024 * 128,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            },
            &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
            "mfx-p-rb",
        )
        .unwrap();
        let up_react = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 256 * 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            },
            &HeapProperties { Type: heap_type::UPLOAD, ..Default::default() },
            "mfx-p-up-react",
        )
        .unwrap();
        unsafe {
            std::ptr::write_bytes(up_react.cpu_ptr().unwrap(), 0, 256 * 64);
        }

        let rtv_color = TargetView::rtv(&color, None).unwrap();
        let dsv_depth = TargetView::dsv(&depth, None).unwrap();
        let rtv_motion = TargetView::rtv(&motion, None).unwrap();

        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_color, [0.5, 1.0, 0.25, 1.0], &[]).unwrap();
            l.clear_dsv(&dsv_depth, true, 0.5, false, 0, &[]).unwrap();
            l.clear_rtv(&rtv_motion, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
        }
        l.copy_texture_region(
            CopyLoc::Subresource(&reactive_srv, 0),
            [0, 0, 0],
            CopyLoc::Footprint(
                &up_react,
                PlacedFootprint {
                    offset: 0,
                    format: 61,
                    width: 64,
                    height: 64,
                    depth: 1,
                    row_pitch: 256,
                    _pad: 0,
                },
            ),
            None,
        )
        .unwrap();
        let mut params = TemporalUpscaleParams::new(&out_uav, &color, &depth, &motion, [64, 64], [128, 128]);
        params.reset = true;
        params.depth_reversed = true;
        params.reactive_mask = Some(&reactive_srv);
        let _ = l.upscale_temporal_with_backend(&params).unwrap();
        l.copy_texture_region(
            CopyLoc::Footprint(
                &rb,
                PlacedFootprint {
                    offset: 0,
                    format: 10,
                    width: 128,
                    height: 128,
                    depth: 1,
                    row_pitch: 1024,
                    _pad: 0,
                },
            ),
            [0, 0, 0],
            CopyLoc::Subresource(&out_uav, 0),
            None,
        )
        .unwrap();
        l.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();

        let f16_to_f32 = |bits: u16| -> f32 {
            let s = ((bits >> 15) as u32) << 31;
            let e = ((bits >> 10) & 0x1f) as u32;
            let m = (bits & 0x3ff) as u32;
            if e == 0 {
                f32::from_bits(s)
            } else if e == 31 {
                f32::from_bits(s | 0x7f80_0000 | (m << 13))
            } else {
                f32::from_bits(s | ((e + 112) << 23) | (m << 13))
            }
        };
        let px = unsafe { std::slice::from_raw_parts(rb.cpu_ptr().unwrap() as *const u16, 128 * 512) };
        let base = (64 * 128 + 64) * 4;
        let r = f16_to_f32(px[base]);
        let g = f16_to_f32(px[base + 1]);
        let b = f16_to_f32(px[base + 2]);
        assert!(r.is_finite() && g.is_finite() && b.is_finite(), "non-finite MetalFX output ({r},{g},{b})");
        assert!((g - 1.0).abs() < 0.25 && (r - 0.5).abs() < 0.25, "unexpected MetalFX output ({r},{g},{b})");
    }

    #[test]
    fn storage_options_uses_cached_shared_upload_on_unified_memory() {
        let _ = super::super::device();
        let make = |ty| HeapProperties { Type: ty, ..HeapProperties::default() };
        let upload = make(crate::types::heap_type::UPLOAD);
        let readback = make(crate::types::heap_type::READBACK);
        let default = make(crate::types::heap_type::DEFAULT);
        let base = MTLResourceOptions::HazardTrackingModeUntracked;
        assert_eq!(storage_options(&default), base | MTLResourceOptions::StorageModePrivate);
        assert_eq!(storage_options(&readback), base | MTLResourceOptions::StorageModeShared);
        let expected_upload = if super::super::device().is_some_and(|d| d.unified_memory) {
            base | MTLResourceOptions::StorageModeShared
        } else {
            base | MTLResourceOptions::StorageModeShared | MTLResourceOptions::CPUCacheModeWriteCombined
        };
        assert_eq!(storage_options(&upload), expected_upload);
        assert_eq!(std::mem::offset_of!(BufVaCache, last), 0);
        assert_eq!(std::mem::offset_of!(TexIdCache, last), 0);
    }
}
