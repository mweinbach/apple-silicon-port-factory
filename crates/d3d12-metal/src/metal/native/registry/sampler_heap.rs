//! D3D sampler heaps whose writes and copies go through the bridge.
//!
//! Metal can intern distinct D3D samplers, even an ordinary sampler and
//! one with an unsupported description. Keep the admission result of the
//! actual write alongside its 24 encoded bytes. Raw heaps retain the
//! conservative lookup by encoded value.

use super::{enabled, registry, Registry, Slot, LIVE};
use crate::metal::{
    descriptor::{heap_kind, DescriptorHeap},
    native::views::{sampler_fact, SamplerFact},
    views::{self, Entry, SamplerDesc},
};

pub(super) type Heaps = super::slot_writes::Heaps<SamplerFact>;
type Fact = Result<SamplerFact, &'static str>;

impl Registry {
    pub(in crate::metal::native) fn sampler(&self, slot: Slot, addr: Option<usize>) -> Fact {
        if let Some(addr) = addr {
            if let Some(fact) = self.sampler_heaps.get(addr, slot.to_bytes())? {
                return Ok(*fact);
            }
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
            .register(heap.cpu_base, count as usize);
    }
    Ok(heap)
}

unsafe fn store(dst: usize, entry: Option<(Entry, &SamplerDesc)>) {
    let bytes = entry.map_or([0; size_of::<Entry>()], |(b, _)| b);
    if let Some(live) = LIVE.get() {
        let mut live = live.write().unwrap();
        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
        if live.sampler_heaps.contains(dst) {
            let fact = entry
                .ok_or("sampler creation failed")
                .and_then(|(_, d)| sampler_fact(d));
            live.sampler_heaps.put(dst, bytes, fact);
        }
    } else {
        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
    }
    #[cfg(target_os = "macos")]
    match entry {
        Some((_, d)) => crate::metal::dispatch_snapshot::slots::sampler(dst, d, Some(&bytes)),
        None => crate::metal::dispatch_snapshot::slots::forget_heap(dst, 1),
    }
}

/// Write a D3D sampler, or a null entry on failure.
///
/// # Safety
/// `dst` must be a live, exclusively writable sampler descriptor. The caller
/// must synchronize writes against submission and GPU use.
pub unsafe fn write(dst: usize, desc: &SamplerDesc) -> Result<(), String> {
    let entry = views::sampler_entry(desc);
    unsafe { store(dst, entry.as_ref().ok().map(|&b| (b, desc))) };
    entry.map(|_| ())
}

/// Replace a sampler when the bridge cannot decode its description.
///
/// # Safety
/// Same requirements as [write].
pub unsafe fn failed_write(dst: usize) {
    unsafe { store(dst, None) };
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
    if let Some(live) = LIVE.get() {
        unsafe { live.write().unwrap().sampler_heaps.copy(dst, src, count) };
    } else {
        unsafe { std::ptr::copy(src as *const Entry, dst as *mut Entry, count) };
    }
    #[cfg(target_os = "macos")]
    crate::metal::dispatch_snapshot::slots::copy(dst, src, count);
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
        let mut storage = [bytes; 6];
        let base = storage.as_mut_ptr() as usize;
        let at = |i: usize| base + i * size_of::<Entry>();
        live.sampler_heaps.register(base, 4);
        let ordinary = Ok(SamplerFact {
            native_words: None,
            spatial: views::Spatial::Point,
            linear_mips: false,
            comparison: false,
            anisotropic: false,
            border: false,
            negative_border: [0; 3],
            limits: None,
            projectable: 3,
        });
        let compare = Ok(SamplerFact {
            native_words: None,
            spatial: views::Spatial::Point,
            linear_mips: false,
            comparison: true,
            anisotropic: false,
            border: false,
            negative_border: [0; 3],
            limits: None,
            projectable: 0,
        });
        live.sampler_heaps.put(at(0), bytes, ordinary);
        live.sampler_heaps.put(at(1), bytes, compare);
        live.sampler_heaps.put(at(2), bytes, Err("unsupported"));
        unsafe { live.sampler_heaps.copy(at(1), at(0), 3) };
        assert_eq!(live.sampler(slot, Some(at(1))), ordinary);
        assert_eq!(live.sampler(slot, Some(at(2))), compare);
        assert_eq!(live.sampler(slot, Some(at(3))), Err("unsupported"));
        assert!(live.sampler(Slot::sampler(8, 0.0), Some(base)).is_err());
        assert!(live.sampler(Slot::sampler(7, 1.0), Some(base)).is_err());
        assert_eq!(live.sampler(slot, None), Err("ambiguous"));

        unsafe { live.sampler_heaps.copy(base, at(1), 3) };
        assert_eq!(live.sampler(slot, Some(at(1))), compare);
        assert_eq!(live.sampler(slot, Some(at(2))), Err("unsupported"));
        unsafe { live.sampler_heaps.copy(base, at(5), 1) };
        assert_eq!(live.sampler(slot, Some(base)), Err("ambiguous"));
        live.sampler_heaps.forget(base);
        live.sampler_heaps.register(base, 4);
        assert_eq!(live.sampler(slot, Some(at(1))), Err("ambiguous"));
    }
}
