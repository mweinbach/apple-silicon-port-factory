//! D3D sampler heaps whose writes and copies go through the bridge.
//!
//! Metal can intern distinct D3D samplers, even an ordinary sampler and
//! one with an unsupported description. Keep the admission result of the
//! actual write alongside its 24 encoded bytes. Raw heaps retain the
//! conservative lookup by encoded value.

use super::{enabled, registry, Registry, Slot, LIVE_SAMPLER_HEAPS};
use crate::metal::{
    descriptor::{heap_kind, DescriptorHeap},
    native::views::{sampler_fact, SamplerFact},
    views::{self, Entry, SamplerDesc},
};

type Heaps = super::slot_writes::Heaps<SamplerFact>;
type Fact = Result<SamplerFact, &'static str>;

impl Registry {
    fn sampler_in(&self, heaps: Option<&Heaps>, slot: Slot, addr: Option<usize>) -> Fact {
        if let (Some(heaps), Some(addr)) = (heaps, addr) {
            if let Some(fact) = heaps.get(addr, slot.to_bytes())? {
                return Ok(fact);
            }
        }
        *self
            .samplers
            .get(&slot)
            .ok_or("unknown Metal sampler or altered bias")?
    }

    pub(in crate::metal::native) fn sampler(&self, slot: Slot, addr: Option<usize>) -> Fact {
        LIVE_SAMPLER_HEAPS
            .with_read(|heaps| self.sampler_in(Some(heaps), slot, addr))
            .unwrap_or_else(|| self.sampler_in(None, slot, addr))
    }
}

/// Create a sampler heap for an API that owns all writes, including CPU-only
/// source descriptors. Use only [write] and [copy] to populate this heap.
/// Use [DescriptorHeap::new] instead if raw slot writes are needed.
pub fn new(count: u32, visible: bool, label: &str) -> Result<DescriptorHeap, String> {
    let heap = DescriptorHeap::new(heap_kind::SAMPLER, count, visible, label)?;
    if enabled() {
        let _ = registry();
        LIVE_SAMPLER_HEAPS.register_with(
            heap.cpu_base,
            count as usize,
            false,
            super::trust_managed_bytes(),
        );
    }
    Ok(heap)
}

unsafe fn store(dst: usize, entry: Option<(Entry, &SamplerDesc)>) {
    let bytes = entry.map_or([0; size_of::<Entry>()], |(b, _)| b);
    if LIVE_SAMPLER_HEAPS
        .with_read(|heaps| unsafe {
            heaps.write_and_put(dst, bytes, || {
                entry
                    .ok_or("sampler creation failed")
                    .and_then(|(_, d)| sampler_fact(d))
            });
        })
        .is_none()
    {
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
    if unsafe { LIVE_SAMPLER_HEAPS.copy_direct::<false>(dst, src, count) }.is_none() {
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
        let mut heaps = Heaps::default();
        let slot = Slot::sampler(7, 0.0);
        let bytes = slot.to_bytes();
        live.samplers.insert(slot, Err("ambiguous"));
        let mut storage = [bytes; 6];
        let base = storage.as_mut_ptr() as usize;
        let at = |i: usize| base + i * size_of::<Entry>();
        heaps.register(base, 4);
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
        heaps.put(at(0), bytes, ordinary);
        heaps.put(at(1), bytes, compare);
        heaps.put(at(2), bytes, Err("unsupported"));
        unsafe { heaps.copy(at(1), at(0), 3) };
        assert_eq!(live.sampler_in(Some(&heaps), slot, Some(at(1))), ordinary);
        assert_eq!(live.sampler_in(Some(&heaps), slot, Some(at(2))), compare);
        assert_eq!(
            live.sampler_in(Some(&heaps), slot, Some(at(3))),
            Err("unsupported")
        );
        assert!(live
            .sampler_in(Some(&heaps), Slot::sampler(8, 0.0), Some(base))
            .is_err());
        assert!(live
            .sampler_in(Some(&heaps), Slot::sampler(7, 1.0), Some(base))
            .is_err());
        assert_eq!(live.sampler_in(Some(&heaps), slot, None), Err("ambiguous"));

        unsafe { heaps.copy(base, at(1), 3) };
        assert_eq!(live.sampler_in(Some(&heaps), slot, Some(at(1))), compare);
        assert_eq!(
            live.sampler_in(Some(&heaps), slot, Some(at(2))),
            Err("unsupported")
        );
        unsafe { heaps.copy(base, at(5), 1) };
        assert_eq!(
            live.sampler_in(Some(&heaps), slot, Some(base)),
            Err("ambiguous")
        );
        heaps.forget(base);
        heaps.register(base, 4);
        assert_eq!(
            live.sampler_in(Some(&heaps), slot, Some(at(1))),
            Err("ambiguous")
        );
    }
}
