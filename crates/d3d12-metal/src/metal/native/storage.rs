//! Disjoint private argument ranges. Each recording has a cursor for roots,
//! and each submission attempt has a separate cursor for projected tables.
//! Neither can rewind or recycle a range while a recording, report or queue
//! lease still refers to it. In particular, command allocator reset does
//! not own the lifetime of the CPU-visible reports.
use super::guarded::Shared;
use objc2_metal::MTLBuffer;
use std::{ptr::NonNull, sync::Arc};

const PAGE: usize = 64 * 1024;
const ALIGN: usize = 256;

#[derive(Default)]
pub(super) struct Pages {
    tail: Option<Region>,
}

// Cache both immutable bases once per Metal allocation. The Shared owner
// keeps the mapping and residency valid until the last range or pin drops.
pub(super) struct Page {
    owner: Shared,
    gpu: u64,
    cpu: NonNull<u8>,
}

// SAFETY: The mapping never moves. The recording owns disjoint ranges,
// only its exclusive submission claimant patches them, and CPU report
// readers wait for the GPU. No safe method exposes a mutable reference.
unsafe impl Send for Page {}
unsafe impl Sync for Page {}

#[derive(Clone)]
pub(super) struct Region {
    buffer: Arc<Page>,
    start: usize,
    len: usize,
}

impl Pages {
    pub(super) fn reserve(&mut self, bytes: usize) -> Result<Region, String> {
        if bytes == 0 {
            return Err("empty private argument range".into());
        }
        if bytes > PAGE {
            return Region::new(bytes);
        }
        if self.tail.as_ref().is_none_or(|t| t.len < bytes) {
            self.tail = Some(Region::new(PAGE)?);
        }
        let tail = self.tail.as_mut().unwrap();
        let result = Region {
            buffer: tail.buffer.clone(),
            start: tail.start,
            len: bytes,
        };
        let used = bytes.next_multiple_of(ALIGN);
        tail.start += used;
        tail.len -= used;
        Ok(result)
    }
}

impl Region {
    fn new(bytes: usize) -> Result<Self, String> {
        let owner = Shared::new(bytes)?;
        Ok(Self {
            buffer: Arc::new(Page {
                gpu: owner.0.gpuAddress(),
                cpu: owner.0.contents().cast(),
                owner,
            }),
            start: 0,
            len: bytes,
        })
    }

    pub(super) fn address(&self) -> u64 {
        self.buffer.gpu + self.start as u64
    }

    // Check against this reservation, including for embedded reports. The
    // backing MTLBuffer can also contain unrelated draws on either side.
    pub(super) fn range(&self, offset: usize, bytes: usize) -> Result<(&Shared, usize), String> {
        if offset.checked_add(bytes).is_none_or(|end| end > self.len) {
            return Err("private arguments outside reserved range".into());
        }
        Ok((&self.buffer.owner, self.start + offset))
    }

    pub(super) fn ptr(&self, offset: usize, bytes: usize) -> Result<*mut u8, String> {
        let (_, start) = self.range(offset, bytes)?;
        // SAFETY: range checked the offset within this live shared allocation.
        Ok(unsafe { self.buffer.cpu.as_ptr().add(start) })
    }

    pub(super) fn pin(&self, pages: &mut Vec<Arc<Page>>) {
        if pages.last().is_none_or(|p| !Arc::ptr_eq(p, &self.buffer)) {
            pages.push(self.buffer.clone());
        }
    }
}

#[test]
fn private_ranges_are_disjoint_bounded_and_pinned() {
    if crate::metal::device().is_none() {
        eprintln!("skipping private arguments test (requires Metal 4)");
        return;
    }
    let mut pages = Pages::default();
    assert!(pages.reserve(0).is_err());
    let a = pages.reserve(1).unwrap();
    let large = pages.reserve(PAGE + 1).unwrap();
    let b = pages.reserve(PAGE - ALIGN).unwrap();
    let c = pages.reserve(1).unwrap();
    assert!(Arc::ptr_eq(&a.buffer, &b.buffer));
    assert!(!Arc::ptr_eq(&a.buffer, &large.buffer));
    assert!(!Arc::ptr_eq(&b.buffer, &c.buffer));
    assert_eq!(b.address(), a.address() + ALIGN as u64);
    assert!(a.ptr(0, 2).is_err());
    assert!(b.ptr(usize::MAX, 1).is_err());
    assert!(large.ptr(PAGE, 1).is_ok());
    assert!(large.ptr(PAGE, 2).is_err());
    let weak = Arc::downgrade(&a.buffer);
    let mut pins = Vec::new();
    a.pin(&mut pins);
    b.pin(&mut pins);
    assert_eq!(pins.len(), 1);
    drop((a, b, pages));
    assert!(weak.upgrade().is_some());
    drop(pins);
    assert!(weak.upgrade().is_none());
}
