//! Disjoint private argument ranges. Each recording has a cursor for roots,
//! and each submission attempt has a separate cursor for projected tables.
//! Neither can rewind or recycle a range while a recording, report or queue
//! lease still refers to it. In particular, command allocator reset does
//! not own the lifetime of the CPU-visible reports.
use super::guarded::Shared;
use objc2_metal::MTLBuffer;
use std::{
    cell::RefCell,
    ptr::NonNull,
    sync::{Arc, Mutex},
};

const PAGE: usize = 256 * 1024;
const ALIGN: usize = 256;
// Cover concurrent thread-local tails and in-flight GPU completion holds across
// frames (at most 64 MiB, allocated on demand) while pooling large tables too.
const MAX_POOLED_PAGES: usize = 256;

thread_local! {
    // Share one bump-allocated 256 KiB tail per recording/submission thread so
    // dozens of small command lists do not each pin a mostly-empty page.
    static SHARED_PAGES: RefCell<Pages> = const { RefCell::new(Pages { tail: None }) };
}

pub(super) fn reserve_shared(bytes: usize) -> Result<Region, String> {
    SHARED_PAGES.with(|pages| pages.borrow_mut().reserve(bytes))
}

// Reuse already-resident 256 KiB shared pages after the last `Arc<Page>` (and
// its queue completion hold) drops, avoiding per-dispatch `MTLBuffer` creation
// and `MTLResidencySet` churn. `Weak<Page>` still expires on `Page::drop`.
struct Pooled(Shared);
// SAFETY: A page enters the pool only from `Page::drop` after every `Region`
// and queue completion hold has dropped; no GPU or CPU reference remains.
unsafe impl Send for Pooled {}

static PAGE_POOL: Mutex<Vec<Pooled>> = Mutex::new(Vec::new());

fn acquire_page() -> Result<(Shared, bool), String> {
    if let Some(Pooled(buf)) = PAGE_POOL.lock().unwrap_or_else(|e| e.into_inner()).pop() {
        return Ok((buf, true));
    }
    Ok((Shared::new(PAGE)?, false))
}

#[derive(Default)]
pub(super) struct Pages {
    tail: Option<Region>,
}

// Cache both immutable bases once per Metal allocation. The Shared owner
// keeps the mapping and residency valid until the last range or pin drops.
pub(super) struct Page {
    owner: Option<Shared>,
    gpu: u64,
    cpu: NonNull<u8>,
    reused: bool,
}

impl Drop for Page {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            if owner.0.length() == PAGE {
                let mut pool = PAGE_POOL.lock().unwrap_or_else(|e| e.into_inner());
                if pool.len() < MAX_POOLED_PAGES {
                    pool.push(Pooled(owner));
                }
            }
        }
    }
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
        if tail.buffer.reused {
            // Preserve Metal's zero-initialized buffer contract for callers
            // that leave sparse gaps (e.g., excluded slots, view_lod, draw).
            // SAFETY: `tail.len >= bytes` and this slice is exclusively owned.
            unsafe { std::ptr::write_bytes(tail.buffer.cpu.as_ptr().add(tail.start), 0, bytes) };
        }
        let used = bytes.next_multiple_of(ALIGN);
        tail.start += used;
        tail.len -= used;
        Ok(result)
    }
}

impl Region {
    fn new(bytes: usize) -> Result<Self, String> {
        let (owner, reused) =
            if bytes == PAGE { acquire_page()? } else { (Shared::new(bytes)?, false) };
        Ok(Self {
            buffer: Arc::new(Page {
                gpu: owner.0.gpuAddress(),
                cpu: owner.0.contents().cast(),
                owner: Some(owner),
                reused,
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
        Ok((self.buffer.owner.as_ref().unwrap(), self.start + offset))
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
    unsafe { std::ptr::write_bytes(a.ptr(0, 1).unwrap(), 0xa5, 1) };
    drop((a, b, pages));
    assert!(weak.upgrade().is_some());
    drop(pins);
    assert!(weak.upgrade().is_none());
    let mut reused = Pages::default();
    let fresh = reused.reserve(16).unwrap();
    let bytes = unsafe { std::slice::from_raw_parts(fresh.ptr(0, 16).unwrap(), 16) };
    assert!(bytes.iter().all(|&b| b == 0));
}
