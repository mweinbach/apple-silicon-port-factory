//! D3D sampler heaps whose writes and copies go through the bridge.
//!
//! Metal can intern distinct D3D samplers, even an ordinary sampler and
//! one with an unsupported description. Keep the admission result of the
//! actual write. The 24 bytes used by shaders and by existing caches stay
//! unchanged. Raw heaps retain the conservative lookup by encoded value.

use super::{enabled, registry, Registry, Slot, LIVE};
use crate::metal::{
    descriptor::{heap_kind, DescriptorHeap},
    native::views::{sampler_fact, SamplerFact},
    views::{self, Entry, SamplerDesc},
};
use std::collections::BTreeMap;

const STRIDE: usize = size_of::<Entry>();
type Fact = Result<SamplerFact, &'static str>;

#[derive(Default)]
pub(super) struct Heaps {
    ends: BTreeMap<usize, usize>,
    writes: BTreeMap<usize, (Entry, Fact)>,
}

impl Heaps {
    fn contains(&self, addr: usize) -> bool {
        self.ends
            .range(..=addr)
            .next_back()
            .is_some_and(|(&start, &end)| addr < end && (addr - start).is_multiple_of(STRIDE))
    }

    fn put(&mut self, dst: usize, value: Option<(Entry, Fact)>) {
        if !self.contains(dst) {
            return;
        }
        if let Some(value) = value {
            self.writes.insert(dst, value);
        } else {
            self.writes.remove(&dst);
        }
    }

    fn copy(&mut self, dst: usize, src: usize, count: usize) {
        // Use the same direction as memmove. An unknown source must erase
        // an older proof even when the old and new Metal bytes are equal.
        for n in 0..count {
            let off = if dst > src { count - 1 - n } else { n } * STRIDE;
            self.put(dst + off, self.writes.get(&(src + off)).copied());
        }
    }

    pub(super) fn forget(&mut self, base: usize) {
        if let Some(end) = self.ends.remove(&base) {
            while let Some((&key, _)) = self.writes.range(base..end).next() {
                self.writes.remove(&key);
            }
        }
    }
}

impl Registry {
    pub(in crate::metal::native) fn sampler(&self, slot: Slot, addr: Option<usize>) -> Fact {
        if let Some((bytes, fact)) = addr.and_then(|a| self.sampler_heaps.writes.get(&a)) {
            if *bytes != slot.to_bytes() {
                return Err("live sampler bytes disagree with the recorded write");
            }
            return *fact;
        }
        *self
            .samplers
            .get(&slot)
            .ok_or("unknown Metal sampler or altered bias")?
    }
}

/// Create a sampler heap for an API that owns all writes, including CPU-only
/// source descriptors. Use only [write] and [copy] to populate this heap.
/// Use [DescriptorHeap::new] instead if raw slot writes are needed.
pub fn new(count: u32, visible: bool, label: &str) -> Result<DescriptorHeap, String> {
    let heap = DescriptorHeap::new(heap_kind::SAMPLER, count, visible, label)?;
    if enabled() {
        registry()
            .write()
            .unwrap()
            .sampler_heaps
            .ends
            .insert(heap.cpu_base, heap.cpu_base + count as usize * STRIDE);
    }
    Ok(heap)
}

/// Write a D3D sampler, or a null entry on failure.
///
/// # Safety
/// `dst` must be a live, exclusively writable sampler descriptor. The caller
/// must synchronize writes against submission and GPU use.
pub unsafe fn write(dst: usize, desc: &SamplerDesc) -> Result<(), String> {
    let entry = views::sampler_entry(desc);
    let valid = entry.as_ref().ok();
    unsafe { (dst as *mut Entry).write_unaligned(valid.copied().unwrap_or([0; STRIDE])) };
    #[cfg(target_os = "macos")]
    crate::metal::dispatch_snapshot::slots::sampler(dst, desc, valid);
    if let Some(live) = LIVE.get() {
        live.write()
            .unwrap()
            .sampler_heaps
            .put(dst, valid.map(|b| (*b, sampler_fact(desc))));
    }
    entry.map(|_| ())
}

/// Copy D3D sampler descriptors and their original admission facts.
///
/// # Safety
/// The ranges must cover `count` live sampler descriptors. Source bytes
/// must be readable and the destination exclusively writable. Ranges may
/// overlap. Synchronize against concurrent writes, submission and GPU use.
pub unsafe fn copy(dst: usize, src: usize, count: usize) {
    if count == 0 || dst == src {
        return;
    }
    unsafe { std::ptr::copy(src as *const Entry, dst as *mut Entry, count) };
    #[cfg(target_os = "macos")]
    crate::metal::dispatch_snapshot::slots::copy(dst, src, count);
    if let Some(live) = LIVE.get() {
        live.write().unwrap().sampler_heaps.copy(dst, src, count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interned_bytes_require_the_matching_live_write() {
        let mut live = Registry::default();
        let slot = Slot::sampler(7, 0.0);
        let bytes = slot.to_bytes();
        live.samplers.insert(slot, Err("ambiguous"));
        let ordinary = Ok(SamplerFact { comparison: false, anisotropic: false, projectable: 3 });
        let compare = Ok(SamplerFact { comparison: true, anisotropic: false, projectable: 0 });
        let s = STRIDE;
        live.sampler_heaps.ends.insert(s, 5 * s);
        live.sampler_heaps.put(s, Some((bytes, ordinary)));
        live.sampler_heaps.put(2 * s, Some((bytes, compare)));
        live.sampler_heaps
            .put(3 * s, Some((bytes, Err("unsupported"))));
        live.sampler_heaps.copy(2 * s, s, 3);
        assert_eq!(live.sampler(slot, Some(2 * s)), ordinary);
        assert_eq!(live.sampler(slot, Some(3 * s)), compare);
        assert_eq!(live.sampler(slot, Some(4 * s)), Err("unsupported"));
        assert!(live.sampler(Slot::sampler(8, 0.0), Some(s)).is_err());
        assert!(live.sampler(Slot::sampler(7, 1.0), Some(s)).is_err());
        assert_eq!(live.sampler(slot, None), Err("ambiguous"));

        live.sampler_heaps.copy(s, 2 * s, 3);
        assert_eq!(live.sampler(slot, Some(2 * s)), compare);
        assert_eq!(live.sampler(slot, Some(3 * s)), Err("unsupported"));
        live.sampler_heaps.copy(s, 6 * s, 1);
        assert_eq!(live.sampler(slot, Some(s)), Err("ambiguous"));
        live.sampler_heaps.forget(s);
        live.sampler_heaps.ends.insert(s, 5 * s);
        assert_eq!(live.sampler(slot, Some(2 * s)), Err("ambiguous"));
    }
}
