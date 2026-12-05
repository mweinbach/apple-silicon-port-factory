//! Resource heaps whose bridge owns every descriptor write. The GPU sees
//! the ordinary 24-byte ABI. Native admission also gets the exact creation
//! result, even when different views have identical bytes. Raw heaps keep
//! the conservative lookup by encoding.
//!
//! D3D descriptor copies happen immediately on the CPU and may span several
//! staging heaps. Volatile destinations can change up to submission. Callers
//! must synchronize conflicting accesses and keep submitted slots stable.
//! See https://learn.microsoft.com/windows/win32/direct3d12/copying-descriptors
//! and https://learn.microsoft.com/windows/win32/direct3d12/root-signature-version-1-1.

use super::{enabled, registry, Class, Generation, Registry, Resource, Slot, LIVE};
use crate::metal::{
    descriptor::{self, heap_kind, DescriptorHeap, UavClearLookup},
    views::{self, Encoded, Entry},
};
use dxil_metal::native_dxil::{ResourceAccess, ResourceKind};
use std::{collections::BTreeMap, sync::Arc};

const STRIDE: usize = size_of::<Entry>();

#[derive(Clone, Copy)]
enum Origin {
    Null,
    View(Generation),
    // CBVs and acceleration structure SRVs are created from GPU addresses.
    Address(Generation),
}

struct Write {
    bytes: Entry,
    class: Class,
    origin: Origin,
    // ClearUnorderedAccessView needs the original range, including on a
    // copied CPU handle. Copies share this immutable record, never a heap,
    // allocation, registration or Metal view.
    uav: Option<[u8; 40]>,
}

struct Range {
    end: usize,
    released: bool,
}

#[derive(Default)]
pub(super) struct Heaps {
    ranges: BTreeMap<usize, Range>,
    writes: BTreeMap<usize, Result<Arc<Write>, &'static str>>,
}

impl Heaps {
    fn register(&mut self, base: usize, count: usize) {
        let end = base + count * STRIDE;
        self.ranges.insert(
            base,
            Range {
                end,
                released: false,
            },
        );
    }

    fn range(&self, addr: usize) -> Option<&Range> {
        let (&base, range) = self.ranges.range(..=addr).next_back()?;
        (addr < range.end && (addr - base).is_multiple_of(STRIDE)).then_some(range)
    }

    // Deferred destruction can keep even a CPU staging allocation mapped.
    // Copies made earlier own their records. A later copy from this storage
    // cannot use either the old record or the raw encoding fallback.
    pub(super) fn release(&mut self, base: usize) {
        if let Some(range) = self.ranges.get_mut(&base) {
            range.released = true;
            let end = range.end;
            self.erase(base, end);
        }
    }

    pub(super) fn forget(&mut self, base: usize) {
        if let Some(range) = self.ranges.remove(&base) {
            self.erase(base, range.end);
        }
    }

    fn erase(&mut self, start: usize, end: usize) {
        while let Some((&addr, _)) = self.writes.range(start..end).next() {
            self.writes.remove(&addr);
        }
    }

    // Move in memmove order. Check the actual source while it is still
    // readable, so a damaged copy can never recover its old provenance.
    unsafe fn copy(&mut self, dst: usize, src: usize, count: usize) {
        for n in 0..count {
            let off = if dst > src { count - n - 1 } else { n } * STRIDE;
            let (to, from) = (dst + off, src + off);
            let bytes = unsafe { (from as *const Entry).read_unaligned() };
            unsafe { (to as *mut Entry).write_unaligned(bytes) };
            if self.range(to).is_none() {
                continue;
            }
            let write = if self.range(from).is_some_and(|r| r.released) {
                Err("copied from a released descriptor heap")
            } else if let Some(w) = self.writes.get(&from) {
                match w {
                    Ok(w) if w.bytes != bytes => {
                        Err("copied descriptor bytes disagree with the recorded write")
                    }
                    _ => w.clone(),
                }
            } else {
                self.writes.remove(&to);
                continue;
            };
            self.writes.insert(to, write);
        }
    }
}

impl Registry {
    pub(in crate::metal::native) fn written_view(
        &self,
        address: Option<usize>,
        access: &ResourceAccess,
        slot: Slot,
    ) -> Result<Option<Generation>, &'static str> {
        let Some(w) = address.and_then(|addr| self.resource_heaps.writes.get(&addr)) else {
            return Ok(None);
        };
        let w = w.as_ref().map_err(|&e| e)?;
        if w.bytes != slot.to_bytes() {
            return Err("live descriptor bytes disagree with the recorded write");
        }
        if w.class != access.class {
            return Err("descriptor class disagrees with the recorded write");
        }
        match w.origin {
            Origin::Null => Ok(None),
            Origin::View(generation) => {
                if matches!(
                    access.kind,
                    ResourceKind::AccelerationStructure | ResourceKind::ConstantBuffer { .. }
                ) {
                    return Err("expected an address descriptor");
                }
                Ok(Some(generation))
            }
            Origin::Address(generation) => {
                if !matches!(
                    access.kind,
                    ResourceKind::AccelerationStructure | ResourceKind::ConstantBuffer { .. }
                ) {
                    return Err("unexpected address descriptor");
                }
                if self.address_generation(slot.gpu_va) != Some(generation) {
                    return Err("descriptor backing allocation generation is no longer live");
                }
                Ok(None)
            }
        }
    }
}

/// Create a CPU staging or shader-visible resource heap. Populate it with
/// this module's writers and copies. Use DescriptorHeap::new for raw writes.
pub fn new(count: u32, visible: bool, label: &str) -> Result<DescriptorHeap, String> {
    let h = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, count, visible, label)?;
    if enabled() {
        registry()
            .write()
            .unwrap()
            .resource_heaps
            .register(h.cpu_base, count as usize);
    }
    Ok(h)
}

// Raw range notifications must invalidate even a byte-identical overwrite.
// Normal tracked writes publish the barrier stripes without erasing the tag.
pub(in crate::metal) fn invalidate(addr: usize, bytes: usize) {
    if bytes != 0 {
        if let Some(live) = LIVE.get() {
            live.write()
                .unwrap()
                .resource_heaps
                .erase(addr.saturating_sub(STRIDE - 1), addr.saturating_add(bytes));
        }
    }
}

pub(in crate::metal) fn clear(addr: usize, r: &Resource) -> Option<UavClearLookup> {
    let live = LIVE.get()?.read().unwrap();
    if live.resource_heaps.range(addr)?.released {
        return Some(UavClearLookup::MissingBufferView);
    }
    let lookup = || {
        let w = live.resource_heaps.writes.get(&addr)?.as_ref().ok()?;
        let Origin::View(id) = w.origin else {
            return None;
        };
        // The registered heap cannot retire while this lock is held.
        let slot = unsafe { (addr as *const Slot).read_unaligned() };
        if w.class != Class::Uav || slot.to_bytes() != w.bytes {
            return None;
        }
        let p = live
            .publication((Class::Uav, slot), Some(id), "missing UAV")
            .ok()?;
        if p.owner.released() || matches!(&p.fact, super::Fact::Counter(c) if c.counter.released())
        {
            return None;
        }
        Arc::ptr_eq(&p.owner, &r.native.as_ref()?.owner).then_some(UavClearLookup::Found(w.uav))
    };
    Some(lookup().unwrap_or(UavClearLookup::MissingBufferView))
}

unsafe fn store(
    dst: usize,
    class: Class,
    encoded: Option<Encoded>,
    address_or_null: bool,
    uav: Option<&[u8; 40]>,
) -> bool {
    let bytes = encoded.map_or([0; STRIDE], |e| e.bytes);
    let tracked = if let Some(live) = LIVE.get() {
        let mut live = live.write().unwrap();
        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
        let tracked = live.resource_heaps.range(dst).is_some();
        if tracked {
            let origin = match encoded {
                None => Err("descriptor creation failed"),
                Some(_) if address_or_null && bytes == [0; STRIDE] => Ok(Origin::Null),
                Some(e) if address_or_null => live
                    .address_generation(e.gpu_va())
                    .map(Origin::Address)
                    .ok_or("no unique live backing at descriptor creation"),
                Some(_) if bytes == [0; STRIDE] => Err("non-null resource encoded an empty view"),
                Some(e) => e
                    .view
                    .map(Origin::View)
                    .ok_or("missing native view registration at descriptor creation"),
            };
            let write = origin.map(|origin| {
                Arc::new(Write {
                    bytes,
                    class,
                    origin,
                    uav: uav.copied(),
                })
            });
            live.resource_heaps.writes.insert(dst, write);
        }
        tracked
    } else {
        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
        false
    };
    descriptor::publish_desc_heap_range(dst, STRIDE);
    tracked
}

// The isolated dispatch replayer has already re-encoded the captured D3D
// view on its new resources and checked every relocated byte. Keep that
// exact result through timing switches in an otherwise reference process.
// The caller owns a private live slot with no outstanding GPU access.
#[cfg(target_os = "macos")]
pub(in crate::metal) unsafe fn write_recreated(
    dst: usize,
    class: Class,
    entry: Encoded,
) -> Result<(), String> {
    if !unsafe { store(dst, class, Some(entry), class == Class::Cbv, None) } {
        return Err("native replay requires a tracked resource heap".into());
    }
    Ok(())
}

/// Write a CBV. None writes a null descriptor.
///
/// # Safety
/// The destination must be a live, exclusively writable resource slot.
pub unsafe fn write_cbv(dst: usize, desc: Option<(u64, u32)>) {
    let bytes = desc.map_or([0; STRIDE], |(va, size)| views::cbv_entry(va, size));
    unsafe { store(dst, Class::Cbv, Some(Encoded::plain(bytes)), true, None) };
    #[cfg(target_os = "macos")]
    crate::metal::dispatch_snapshot::slots::cbv(dst, &bytes);
}

unsafe fn write_view(
    dst: usize,
    r: Option<&Resource>,
    uav: bool,
    desc: Option<&[u8; 40]>,
    encoded: Result<Encoded, String>,
) -> Result<(), String> {
    let class = if uav { Class::Uav } else { Class::Srv };
    let entry = encoded.as_ref().ok().copied();
    let tracked = unsafe {
        store(
            dst,
            class,
            entry,
            r.is_none(),
            if uav { desc } else { None },
        )
    };
    // Only legacy heaps need the old pointer-based clear fallback. Never
    // leave a managed heap's pointer in that map after its storage is freed.
    if uav && !tracked {
        if entry.is_some() {
            descriptor::record_uav(dst, r, desc);
        } else {
            descriptor::record_uav(dst, None, None);
        }
    }
    #[cfg(target_os = "macos")]
    crate::metal::dispatch_snapshot::slots::view(
        dst,
        r,
        uav,
        desc,
        entry.as_ref().map(|e| &e.bytes),
    );
    encoded.map(|_| ())
}

/// Write an SRV. A failed creation writes the compatibility null bytes but
/// remains a failed write for native admission.
///
/// # Safety
/// The destination must be a live, exclusively writable resource slot.
pub unsafe fn write_srv(
    dst: usize,
    r: Option<&Resource>,
    desc: Option<&[u8; 40]>,
) -> Result<(), String> {
    unsafe { write_view(dst, r, false, desc, views::encode_srv(r, desc)) }
}

/// Write a UAV, optionally with a counter. Failure behaves as in write_srv.
///
/// # Safety
/// The destination must be a live, exclusively writable resource slot.
pub unsafe fn write_uav(
    dst: usize,
    r: Option<&Resource>,
    counter: Option<(&Resource, u64)>,
    desc: Option<&[u8; 40]>,
) -> Result<(), String> {
    unsafe { write_view(dst, r, true, desc, views::encode_uav(r, counter, desc)) }
}

/// Replace a descriptor whose COM resource or counter could not be resolved.
///
/// # Safety
/// The destination must be a live, exclusively writable resource slot.
pub unsafe fn failed_view(dst: usize, uav: bool) {
    let _ = unsafe { write_view(dst, None, uav, None, Err("foreign resource".into())) };
}

/// Copy resource descriptors, including their original success or failure.
///
/// # Safety
/// Both ranges must contain count live resource slots. The source must be
/// readable and the destination exclusively writable. They may overlap.
#[inline(always)]
pub unsafe fn copy(dst: usize, src: usize, count: usize) {
    if count == 0 || dst == src {
        return;
    }
    if let Some(live) = LIVE.get() {
        unsafe { live.write().unwrap().resource_heaps.copy(dst, src, count) };
    } else if count == 1 {
        // Keep all loads before stores, including for write-combined heaps.
        let words = unsafe { (src as *const [u64; 3]).read_unaligned() };
        unsafe { (dst as *mut [u64; 3]).write_unaligned(words) };
    } else {
        unsafe { std::ptr::copy(src as *const Entry, dst as *mut Entry, count) };
    }
    #[cfg(target_os = "macos")]
    crate::metal::dispatch_snapshot::slots::copy(dst, src, count);
    descriptor::publish_desc_heap_range(dst, count * STRIDE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_copies_move_holes_and_retirement_erases_reused_addresses() {
        let mut memory = [[3u8; STRIDE]; 5];
        let base = memory.as_mut_ptr() as usize;
        let end = base + memory.len() * STRIDE;
        let mut h = Heaps::default();
        h.register(base, memory.len());
        assert!(h.range(base + 1).is_none() && h.range(end).is_none());
        for i in [0, 1, 3, 4] {
            h.writes.insert(
                base + i * STRIDE,
                Ok(Arc::new(Write {
                    bytes: memory[i],
                    class: Class::Uav,
                    origin: Origin::View(Generation::new()),
                    uav: None,
                })),
            );
        }
        let original = h.writes.clone();
        unsafe { h.copy(base + STRIDE, base, 4) };
        for i in [0, 1, 3] {
            assert!(Arc::ptr_eq(
                h.writes[&(base + (i + 1) * STRIDE)].as_ref().unwrap(),
                original[&(base + i * STRIDE)].as_ref().unwrap()
            ));
        }
        assert!(!h.writes.contains_key(&(base + 3 * STRIDE)));
        unsafe { h.copy(base, base + STRIDE, 4) };
        assert!(!h.writes.contains_key(&(base + 2 * STRIDE)));
        assert!(Arc::ptr_eq(
            h.writes[&base].as_ref().unwrap(),
            original[&base].as_ref().unwrap()
        ));
        h.forget(base);
        assert!(h.range(base).is_none());
        h.register(base, memory.len());
        assert!(h.writes.is_empty());
    }
}
