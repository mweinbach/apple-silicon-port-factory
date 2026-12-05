//! Optional CPU descriptor provenance for bridges writing D3D heaps.
//!
//! A raw view and a structured view can have identical Metal entries. Sampler
//! states can also be interned. Mirror actual writes and range copies, including
//! CPU-only source heaps. No descriptor pointers are dereferenced here.

use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

// DescriptorHeap::new initializes configuration before handing out CPU
// handles. Leave just a load and branch on the inline single-copy path.
static TRACKING: AtomicBool = AtomicBool::new(false);

pub(in crate::metal) fn init() {
    let _ = config();
}

pub(super) fn set_tracking(enabled: bool) {
    TRACKING.store(enabled, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    Failed,
    Cbv,
    Unwritten,
    NullBufferSrv([u32; 10]),
    NullTextureSrv([u32; 10]),
    NullOtherSrv([u32; 10]),
    NullTextureUav([u32; 10]),
    View { generation: Option<u64>, uav: bool, desc: Option<ViewDesc> },
    Sampler([u32; 13]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Tagged {
    entry: views::Entry,
    pub(super) origin: Origin,
}

#[derive(Default)]
pub(super) struct Table {
    entries: BTreeMap<usize, Tagged>,
    // Disjoint byte ranges still untouched since a managed visible heap
    // was allocated and zeroed. A failed write, copy from a hole or raw
    // overwrite also removes bytes. Never infer this fact from zero alone.
    fresh: BTreeMap<usize, usize>,
    live: HashMap<usize, u64>,
    next: u64,
}

impl Table {
    fn touch(&mut self, start: usize, end: usize) {
        while let Some((&a, &b)) = self.fresh.range(..end).next_back() {
            if b <= start {
                break;
            }
            self.fresh.remove(&a);
            if b > end {
                self.fresh.insert(end, b);
            }
            if a < start {
                self.fresh.insert(a, start);
                break;
            }
        }
    }

    fn lookup(&self, handle: usize) -> Option<Tagged> {
        if let Some(tag) = self.entries.get(&handle) {
            return Some(*tag);
        }
        let (_, &end) = self.fresh.range(..=handle).next_back()?;
        (handle.checked_add(ENTRY)? <= end)
            .then_some(Tagged { entry: [0; ENTRY], origin: Origin::Unwritten })
    }

    pub(super) fn add(&mut self, key: usize) -> u64 {
        self.next += 1;
        self.live.insert(key, self.next);
        self.next
    }

    pub(super) fn remove(&mut self, key: usize) {
        self.live.remove(&key);
    }

    fn put(&mut self, dst: usize, value: Option<Tagged>) {
        self.touch(dst, dst.saturating_add(ENTRY));
        if let Some(v) = value {
            self.entries.insert(dst, v);
        } else {
            self.entries.remove(&dst);
        }
    }

    fn copy(&mut self, dst: usize, src: usize, count: usize) {
        if dst == src || count == 0 {
            return;
        }
        // A missing source erases any previous destination description.
        // Match the bridge's memmove semantics, including overlapping ranges.
        for n in 0..count {
            let i = if dst > src { count - 1 - n } else { n };
            let off = i * ENTRY;
            self.put(dst + off, self.entries.get(&(src + off)).copied());
        }
    }

    fn invalidate(&mut self, addr: usize, bytes: usize) {
        if bytes == 0 {
            return;
        }
        // Also erase a slot when only its tail was overwritten.
        let range = addr.saturating_sub(ENTRY - 1)..addr.saturating_add(bytes);
        self.touch(addr, range.end);
        while let Some((&k, _)) = self.entries.range(range.clone()).next() {
            self.entries.remove(&k);
        }
    }

    pub(super) fn get(
        &self,
        handle: usize,
        bytes: views::Entry,
        class: DescriptorRangeType,
    ) -> Result<Option<Tagged>, String> {
        let Some(tag) = self.lookup(handle) else { return Ok(None) };
        use DescriptorRangeType as Class;
        if tag.origin == Origin::Failed {
            return Err("D3D descriptor creation failed".into());
        }
        if tag.entry != bytes
            || !matches!(
                (tag.origin, class),
                (Origin::Cbv, Class::Cbv)
                    | (Origin::Unwritten, Class::Srv)
                    | (Origin::NullBufferSrv(_), Class::Srv)
                    | (Origin::NullTextureSrv(_), Class::Srv)
                    | (Origin::NullOtherSrv(_), Class::Srv)
                    | (Origin::NullTextureUav(_), Class::Uav)
                    | (Origin::Sampler(_), Class::Sampler)
                    | (Origin::View { uav: false, .. }, Class::Srv)
                    | (Origin::View { uav: true, .. }, Class::Uav)
            )
        {
            return Err("D3D descriptor bytes or class disagree with the recorded write".into());
        }
        Ok(Some(tag))
    }

    pub(super) fn unchanged(&self, handle: usize, expected: Option<Tagged>) -> bool {
        self.lookup(handle) == expected
    }
}

pub(in crate::metal) fn fresh_heap(base: usize, count: usize) {
    if count != 0 {
        update(|s| {
            s.invalidate(base, count * ENTRY);
            s.fresh.insert(base, base + count * ENTRY);
        });
    }
}

#[inline]
fn update(f: impl FnOnce(&mut Table)) {
    if TRACKING.load(Ordering::Relaxed) {
        update_recording(f);
    }
}

#[cold]
fn update_recording(f: impl FnOnce(&mut Table)) {
    if let Ok(Some(r)) = config() {
        let mut c = r.catalog.lock().unwrap();
        if r.phase.load(Ordering::Relaxed) != STOP {
            f(&mut c.slots);
        }
    }
}

/// Mirror a CBV write. Supply the bytes written to the CPU handle.
#[inline]
pub fn cbv(dst: usize, entry: &views::Entry) {
    update(|s| s.put(dst, Some(Tagged { entry: *entry, origin: Origin::Cbv })));
}

/// Mirror an SRV or UAV write. Pass `None` for a failed creation.
#[inline]
pub fn view(
    dst: usize,
    resource: Option<&Resource>,
    uav: bool,
    desc: Option<&[u8; 40]>,
    entry: Option<&views::Entry>,
) {
    update(|s| {
        let tag = entry.map(|&entry| {
            let desc = ViewDesc::from_d3d(uav, desc);
            let origin = match (resource, uav, desc) {
                (None, false, Some(ViewDesc::Explicit(words))) if words[1] == 1 && entry == [0; ENTRY] => {
                    Origin::NullBufferSrv(words)
                }
                (None, false, Some(ViewDesc::Explicit(words))) if words[1] == 4 && entry == [0; ENTRY] => {
                    Origin::NullTextureSrv(words)
                }
                (None, false, Some(ViewDesc::Explicit(words))) if entry == [0; ENTRY] => {
                    Origin::NullOtherSrv(words)
                }
                (None, true, Some(ViewDesc::Explicit(words)))
                    if matches!(words[1], 4 | 5) && entry == [0; ENTRY] =>
                {
                    Origin::NullTextureUav(words)
                }
                _ => Origin::View {
                    generation: resource.and_then(|r| s.live.get(&key(&r.backing)).copied()),
                    uav,
                    desc,
                },
            };
            Tagged { entry, origin }
        });
        // Remember failed writes across copies. Losing the tag here would
        // misclassify their compatibility bytes as an untracked zero.
        s.put(dst, Some(tag.unwrap_or(Tagged { entry: [0; ENTRY], origin: Origin::Failed })));
    });
}

/// Mirror a sampler write, retaining the application's original bias and flags.
#[inline]
pub fn sampler(dst: usize, desc: &views::SamplerDesc, entry: Option<&views::Entry>) {
    update(|s| {
        // repr(C), exactly 13 four-byte words and no padding.
        let words = unsafe { std::mem::transmute::<views::SamplerDesc, [u32; 13]>(*desc) };
        s.put(dst, entry.map(|&entry| Tagged { entry, origin: Origin::Sampler(words) }));
    });
}

/// Mirror a range copy of resource or sampler descriptors, in entries.
#[inline]
pub fn copy(dst: usize, src: usize, count: usize) {
    update(|s| s.copy(dst, src, count));
}

pub(in crate::metal) fn invalidate(addr: usize, bytes: usize) {
    update(|s| s.invalidate(addr, bytes));
}

pub(in crate::metal) fn forget_heap(base: usize, count: usize) {
    invalidate(base, count.saturating_mul(ENTRY));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_untouched_managed_slots_are_holes() {
        let mut t = Table::default();
        t.fresh.insert(ENTRY, 6 * ENTRY);
        let empty = Some(Tagged {
            entry: [0; ENTRY],
            origin: Origin::Unwritten,
        });
        assert!(t.unchanged(0, None));
        assert!(t.unchanged(ENTRY, empty));
        t.copy(2 * ENTRY, ENTRY, 1);
        assert!(t.unchanged(2 * ENTRY, None));
        t.put(3 * ENTRY, None);
        assert!(t.unchanged(3 * ENTRY, None));
        t.invalidate(5 * ENTRY - 1, 2);
        assert!(t.unchanged(4 * ENTRY, None));
        assert!(t.unchanged(5 * ENTRY, None));
        assert!(t.unchanged(ENTRY, empty));
        assert!(t.get(ENTRY, [1; ENTRY], DescriptorRangeType::Srv).is_err());
        t.invalidate(ENTRY, 5 * ENTRY);
        assert!(t.fresh.is_empty());
    }

    #[test]
    fn raw_partial_overwrites_forget_only_touched_origins() {
        let mut t = Table::default();
        let tag = Tagged { entry: [0; ENTRY], origin: Origin::Cbv };
        for i in 0..4 {
            t.put(i * ENTRY, Some(tag));
        }
        t.invalidate(2 * ENTRY - 1, 2);
        assert!(t.unchanged(0, Some(tag)));
        assert!(t.unchanged(ENTRY, None));
        assert!(t.unchanged(2 * ENTRY, None));
        assert!(t.unchanged(3 * ENTRY, Some(tag)));
    }

    #[test]
    fn copies_move_exact_origins_and_clear_holes_and_reused_heaps() {
        let mut t = Table::default();
        let tag = |stride| Tagged {
            entry: [1; ENTRY],
            origin: Origin::View {
                generation: Some(1),
                uav: false,
                desc: Some(ViewDesc::Explicit([stride; 10])),
            },
        };
        t.put(0, Some(tag(4)));
        t.put(ENTRY, Some(tag(8)));
        t.put(3 * ENTRY, Some(tag(16)));
        t.copy(ENTRY, 0, 3);
        assert!(t.unchanged(ENTRY, Some(tag(4))));
        assert!(t.unchanged(2 * ENTRY, Some(tag(8))));
        assert!(t.unchanged(3 * ENTRY, None));
        t.copy(0, ENTRY, 2);
        assert!(t.unchanged(ENTRY, Some(tag(8))));
        assert!(!t.unchanged(ENTRY, Some(tag(4))));
        assert!(t.get(0, [1; ENTRY], DescriptorRangeType::Uav).is_err());
        assert!(t.get(0, [2; ENTRY], DescriptorRangeType::Srv).is_err());
        t.invalidate(0, 2 * ENTRY);
        assert!(t.unchanged(0, None) && t.unchanged(ENTRY, None));
        assert_eq!(t.get(2 * ENTRY, [1; ENTRY], DescriptorRangeType::Srv).unwrap(), Some(tag(8)));
        let old = t.add(10);
        t.remove(10);
        assert_ne!(t.add(10), old);
    }
}
