//! Pooled, device-resident `MTLBuffer` bump-upload ring shared across backends
//! (`vulkan-metal`, `sm13-metal`, `opengl-metal`).
//!
//! Chunks are allocated with `StorageModeShared | HazardTrackingModeUntracked`,
//! registered once in [`Device::residency`], and returned to a bounded global
//! pool on [`Drop`] (so callers simply store the ring in their submission
//! keep-alive and recycle it automatically after GPU completion).

use crate::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::sync::Mutex;

const DEFAULT_CHUNK_BYTES: usize = 256 * 1024;
#[cfg(target_os = "ios")]
const POOL_BUDGET_BYTES: usize = 16 << 20;
#[cfg(not(target_os = "ios"))]
const POOL_BUDGET_BYTES: usize = 64 << 20;

pub type MtlBuffer = ProtocolObject<dyn MTLBuffer>;

struct PoolChunk {
    buf: Retained<MtlBuffer>,
    cap: usize,
}
unsafe impl Send for PoolChunk {}

struct ChunkPool {
    chunks: Vec<PoolChunk>,
    total_bytes: usize,
}

static CHUNK_POOL: Mutex<ChunkPool> = Mutex::new(ChunkPool {
    chunks: Vec::new(),
    total_bytes: 0,
});

/// Evict all idle pooled upload chunks (called on iOS memory pressure).
pub fn trim_pool(dev: &Device) -> usize {
    let drained = {
        let mut p = CHUNK_POOL.lock().unwrap();
        p.total_bytes = 0;
        std::mem::take(&mut p.chunks)
    };
    let n = drained.len();
    for c in drained {
        dev.remove_resident(ProtocolObject::from_ref(&*c.buf));
    }
    n
}

fn acquire_chunk(dev: &Device, min_bytes: usize) -> Result<PoolChunk, String> {
    let want = min_bytes.max(DEFAULT_CHUNK_BYTES);
    if let Ok(mut p) = CHUNK_POOL.lock() {
        // Best-fit smallest chunk >= want, avoiding reusing an oversized (>4x) chunk for a tiny request.
        let mut best: Option<(usize, usize)> = None;
        for (i, c) in p.chunks.iter().enumerate() {
            if c.cap >= want && c.cap <= want.saturating_mul(4).max(1 << 20) {
                if best.is_none_or(|(_, bc)| c.cap < bc) {
                    best = Some((i, c.cap));
                }
            }
        }
        if let Some((i, _)) = best {
            let c = p.chunks.swap_remove(i);
            p.total_bytes = p.total_bytes.saturating_sub(c.cap);
            return Ok(c);
        }
    }
    let opts = MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked;
    let buf = dev
        .dev
        .newBufferWithLength_options(want, opts)
        .ok_or_else(|| format!("failed to allocate {want}-byte shared upload chunk"))?;
    let cap = buf.length();
    dev.add_resident(ProtocolObject::from_ref(&*buf));
    Ok(PoolChunk { buf, cap })
}

fn release_chunk(dev: &Device, chunk: PoolChunk) {
    if chunk.cap > POOL_BUDGET_BYTES / 2 {
        dev.remove_resident(ProtocolObject::from_ref(&*chunk.buf));
        return;
    }
    let evicted = {
        let mut p = CHUNK_POOL.lock().unwrap();
        p.total_bytes += chunk.cap;
        p.chunks.push(chunk);
        let mut drop_list = Vec::new();
        while p.total_bytes > POOL_BUDGET_BYTES && !p.chunks.is_empty() {
            let c = p.chunks.remove(0);
            p.total_bytes = p.total_bytes.saturating_sub(c.cap);
            drop_list.push(c);
        }
        drop_list
    };
    for c in evicted {
        dev.remove_resident(ProtocolObject::from_ref(&*c.buf));
    }
}

/// Owned bump allocator returning sub-slices of pooled, device-resident `MTLBuffer`s.
pub struct PooledUploadRing {
    dev: Option<&'static Device>,
    cur: Option<(PoolChunk, usize)>,
    used: Vec<PoolChunk>,
}

unsafe impl Send for PooledUploadRing {}
unsafe impl Sync for PooledUploadRing {}

impl PooledUploadRing {
    #[inline]
    pub const fn new(dev: &'static Device) -> Self {
        Self {
            dev: Some(dev),
            cur: None,
            used: Vec::new(),
        }
    }

    #[inline]
    pub const fn empty() -> Self {
        Self {
            dev: None,
            cur: None,
            used: Vec::new(),
        }
    }

    fn ensure_dev(&mut self, dev: &'static Device) {
        if self.dev.is_none() {
            self.dev = Some(dev);
        }
    }

    fn reserve(
        &mut self,
        dev: &'static Device,
        len: usize,
        align: usize,
    ) -> Result<(*mut u8, usize, u64, &Retained<MtlBuffer>), String> {
        self.ensure_dev(dev);
        let align = align.max(1).next_power_of_two();
        let need = len.max(4);
        let fits = self.cur.as_ref().is_some_and(|(c, pos)| {
            let off = pos.next_multiple_of(align);
            off.checked_add(need).is_some_and(|end| end <= c.cap)
        });
        if !fits {
            if let Some((old, _)) = self.cur.take() {
                self.used.push(old);
            }
            let chunk = acquire_chunk(dev, need)?;
            self.cur = Some((chunk, 0));
        }
        let (chunk, pos) = self.cur.as_mut().unwrap();
        let off = pos.next_multiple_of(align);
        *pos = off + need;
        let ptr = unsafe { (chunk.buf.contents().as_ptr() as *mut u8).add(off) };
        let va = chunk.buf.gpuAddress().wrapping_add(off as u64);
        Ok((ptr, off, va, &chunk.buf))
    }

    pub fn alloc_bytes(
        &mut self,
        dev: &'static Device,
        bytes: &[u8],
        align: usize,
    ) -> Result<(Retained<MtlBuffer>, usize, u64), String> {
        let len = bytes.len().max(4);
        let (ptr, off, va, buf) = self.reserve(dev, len, align)?;
        unsafe {
            if !bytes.is_empty() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            }
            if bytes.len() < len {
                std::ptr::write_bytes(ptr.add(bytes.len()), 0, len - bytes.len());
            }
        }
        Ok((buf.clone(), off, va))
    }

    #[inline]
    pub fn alloc_addr(
        &mut self,
        dev: &'static Device,
        bytes: &[u8],
        align: usize,
    ) -> Result<u64, String> {
        let len = bytes.len().max(4);
        let (ptr, _, va, _) = self.reserve(dev, len, align)?;
        unsafe {
            if !bytes.is_empty() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            }
            if bytes.len() < len {
                std::ptr::write_bytes(ptr.add(bytes.len()), 0, len - bytes.len());
            }
        }
        Ok(va)
    }

    pub fn alloc_zeroed(
        &mut self,
        dev: &'static Device,
        len: usize,
        align: usize,
    ) -> Result<(Retained<MtlBuffer>, usize, u64), String> {
        let len = len.max(4);
        let (ptr, off, va, buf) = self.reserve(dev, len, align)?;
        unsafe {
            std::ptr::write_bytes(ptr, 0, len);
        }
        Ok((buf.clone(), off, va))
    }

    /// Detach all currently held chunks into a fresh `PooledUploadRing` (for
    /// keeping alive across an in-flight flush while continuing to allocate).
    pub fn take_chunks(&mut self) -> Self {
        Self {
            dev: self.dev,
            cur: self.cur.take(),
            used: std::mem::take(&mut self.used),
        }
    }

    /// Reset write cursor for synchronous reuse without returning chunks to the pool.
    pub fn reset_sync(&mut self) {
        if let Some(dev) = self.dev {
            for c in self.used.drain(..) {
                release_chunk(dev, c);
            }
        } else {
            self.used.clear();
        }
        if let Some((_, pos)) = self.cur.as_mut() {
            *pos = 0;
        }
    }
}

impl Default for PooledUploadRing {
    fn default() -> Self {
        Self::empty()
    }
}

impl Drop for PooledUploadRing {
    fn drop(&mut self) {
        let Some(dev) = self.dev else { return };
        if let Some((c, _)) = self.cur.take() {
            release_chunk(dev, c);
        }
        for c in self.used.drain(..) {
            release_chunk(dev, c);
        }
    }
}
