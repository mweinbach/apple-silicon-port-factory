//! Sparse CPU provenance shared by managed resource and sampler heaps.
//!
//! `LIVE` protects heap registration and retirement (`&mut self`), while each
//! fixed-size page carries its own mutex so concurrent `Create*View` and
//! `CopyDescriptorsSimple` calls proceed in parallel under `LIVE.read()`.
//! Copies own the immutable record, never the heap or a resource lifetime.
use crate::metal::views::Entry;
use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Mutex, MutexGuard,
    },
};

const STRIDE: usize = size_of::<Entry>();
const PAGE_SLOTS: usize = 64;
const RELEASED_SRC_ERR: &str = "copied from a released descriptor heap";
const RELEASED_OWNER_ERR: &str = "D3D owner was released before submission";
const COPY_MISMATCH_ERR: &str = "copied descriptor bytes disagree with the recorded write";
const LIVE_MISMATCH_ERR: &str = "live descriptor bytes disagree with the recorded write";

#[derive(Clone, Copy)]
struct Write<T> {
    bytes: Entry,
    fact: Result<T, &'static str>,
}

type SlotArray<T> = [Option<Write<T>>; PAGE_SLOTS];

struct Page<T> {
    mask: AtomicU64,
    slots: Mutex<Option<Box<SlotArray<T>>>>,
}

impl<T> Page<T> {
    fn new() -> Self {
        Self {
            mask: AtomicU64::new(0),
            slots: Mutex::new(None),
        }
    }
}

struct Range<T> {
    base: usize,
    count: usize,
    end: usize,
    released: bool,
    total: AtomicUsize,
    pages: Vec<Page<T>>,
}

enum LockedPair<'a, T> {
    Same(MutexGuard<'a, Option<Box<SlotArray<T>>>>),
    Diff(
        MutexGuard<'a, Option<Box<SlotArray<T>>>>,
        MutexGuard<'a, Option<Box<SlotArray<T>>>>,
    ),
}

#[inline]
fn lock_pair<'a, T>(dst: &'a Page<T>, src: &'a Page<T>) -> LockedPair<'a, T> {
    if std::ptr::eq(dst, src) {
        return LockedPair::Same(dst.slots.lock().unwrap());
    }
    if (dst as *const Page<T> as usize) < (src as *const Page<T> as usize) {
        let gd = dst.slots.lock().unwrap();
        let gs = src.slots.lock().unwrap();
        LockedPair::Diff(gd, gs)
    } else {
        let gs = src.slots.lock().unwrap();
        let gd = dst.slots.lock().unwrap();
        LockedPair::Diff(gd, gs)
    }
}

#[inline]
fn alloc_slots<T: Copy>() -> Box<SlotArray<T>> {
    vec![None; PAGE_SLOTS]
        .into_boxed_slice()
        .try_into()
        .ok()
        .unwrap()
}

#[inline(always)]
fn range_mask(off: usize, len: usize) -> u64 {
    debug_assert!(len > 0 && off + len <= PAGE_SLOTS);
    let bits = if len >= 64 {
        u64::MAX
    } else {
        (1u64 << len) - 1
    };
    bits << off
}

#[inline(always)]
fn commit_mask(mask: &AtomicU64, total: &AtomicUsize, old: u64, new: u64) {
    if old != new {
        let added = (new & !old).count_ones() as usize;
        let removed = (old & !new).count_ones() as usize;
        if added > removed {
            total.fetch_add(added - removed, Ordering::Release);
            mask.store(new, Ordering::Release);
        } else {
            mask.store(new, Ordering::Release);
            if removed > added {
                total.fetch_sub(removed - added, Ordering::Release);
            }
        }
    }
}

#[inline]
fn set_slot_bit<T: Copy>(
    guard: &mut Option<Box<SlotArray<T>>>,
    off: usize,
    val: Option<Write<T>>,
    mask: &mut u64,
) {
    let bit = 1u64 << off;
    match val {
        Some(entry) => {
            let arr = guard.get_or_insert_with(alloc_slots);
            arr[off] = Some(entry);
            *mask |= bit;
        }
        None => {
            if let Some(arr) = guard.as_mut() {
                arr[off] = None;
            }
            *mask &= !bit;
        }
    }
}

#[inline]
fn set_slot<T: Copy>(
    page: &Page<T>,
    total: &AtomicUsize,
    guard: &mut Option<Box<SlotArray<T>>>,
    off: usize,
    val: Option<Write<T>>,
) {
    let old = page.mask.load(Ordering::Relaxed);
    let mut new = old;
    set_slot_bit(guard, off, val, &mut new);
    commit_mask(&page.mask, total, old, new);
}

#[inline]
fn clear_mask<T: Copy>(
    page: &Page<T>,
    total: &AtomicUsize,
    guard: &mut Option<Box<SlotArray<T>>>,
    bits: u64,
) {
    let old = page.mask.load(Ordering::Relaxed);
    let mut rem = old & bits;
    if rem == 0 {
        return;
    }
    if let Some(arr) = guard.as_mut() {
        while rem != 0 {
            let k = rem.trailing_zeros() as usize;
            rem &= rem - 1;
            arr[k] = None;
        }
    }
    commit_mask(&page.mask, total, old, old & !bits);
}

#[cold]
#[inline(never)]
fn write_mismatch<T: Copy>(dst: &mut Option<Write<T>>, bytes: Entry) {
    *dst = Some(Write {
        bytes,
        fact: Err(COPY_MISMATCH_ERR),
    });
}

#[inline(always)]
fn copy_present_slot<T: Copy>(dst: &mut Option<Write<T>>, src: &Option<Write<T>>, dst_bytes: Entry) {
    debug_assert!(!std::ptr::eq(dst, src));
    if let Some(w) = src {
        if w.bytes == dst_bytes {
            // SAFETY: `dst` and `src` are distinct slots of `Option<Write<T>>` (`T: Copy`).
            // Copying the enum verbatim avoids spilling 48-byte values through stack temporaries.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    src as *const Option<Write<T>>,
                    dst as *mut Option<Write<T>>,
                    1,
                );
            }
        } else {
            write_mismatch(dst, dst_bytes);
        }
    }
}

#[inline]
fn copy_entry_bytes<T: Copy>(dst_bytes: Entry, src_slot: Option<Write<T>>) -> Option<Write<T>> {
    let w = src_slot?;
    if w.bytes != dst_bytes {
        Some(Write {
            bytes: dst_bytes,
            fact: Err(COPY_MISMATCH_ERR),
        })
    } else {
        Some(w)
    }
}

#[inline]
fn next_run(
    cursor: usize,
    count: usize,
    d0: usize,
    s0: usize,
    forward: bool,
) -> (usize, usize, usize) {
    if forward {
        let doff = (d0 + cursor) % PAGE_SLOTS;
        let soff = (s0 + cursor) % PAGE_SLOTS;
        let chunk = (count - cursor).min(PAGE_SLOTS - doff).min(PAGE_SLOTS - soff);
        (cursor, chunk, cursor + chunk)
    } else {
        let doff_end = (d0 + cursor - 1) % PAGE_SLOTS + 1;
        let soff_end = (s0 + cursor - 1) % PAGE_SLOTS + 1;
        let chunk = cursor.min(doff_end).min(soff_end);
        let start = cursor - chunk;
        (start, chunk, start)
    }
}

#[inline]
fn next_dst_run(cursor: usize, count: usize, d0: usize, forward: bool) -> (usize, usize, usize) {
    if forward {
        let doff = (d0 + cursor) % PAGE_SLOTS;
        let chunk = (count - cursor).min(PAGE_SLOTS - doff);
        (cursor, chunk, cursor + chunk)
    } else {
        let doff_end = (d0 + cursor - 1) % PAGE_SLOTS + 1;
        let chunk = cursor.min(doff_end);
        let start = cursor - chunk;
        (start, chunk, start)
    }
}

#[inline]
unsafe fn copy_disjoint_entries(dst: usize, src: usize, count: usize) {
    if count == 1 {
        let bytes = unsafe { (src as *const Entry).read_unaligned() };
        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
    } else {
        unsafe { std::ptr::copy_nonoverlapping(src as *const Entry, dst as *mut Entry, count) };
    }
}

#[inline]
unsafe fn copy_raw_entries(dst: usize, src: usize, count: usize) {
    if count == 1 {
        let bytes = unsafe { (src as *const Entry).read_unaligned() };
        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
    } else {
        unsafe { std::ptr::copy(src as *const Entry, dst as *mut Entry, count) };
    }
}

pub(super) struct Heaps<T> {
    ranges: Vec<Range<T>>,
}

impl<T> Default for Heaps<T> {
    fn default() -> Self {
        Self { ranges: Vec::new() }
    }
}

impl<T> Heaps<T> {
    pub(super) fn register(&mut self, base: usize, count: usize) {
        let end = base + count * STRIDE;
        let num_pages = count.div_ceil(PAGE_SLOTS);
        let mut pages = Vec::with_capacity(num_pages);
        pages.resize_with(num_pages, Page::new);
        let range = Range {
            base,
            count,
            end,
            released: false,
            total: AtomicUsize::new(0),
            pages,
        };
        match self.ranges.binary_search_by_key(&base, |r| r.base) {
            Ok(i) => self.ranges[i] = range,
            Err(i) => self.ranges.insert(i, range),
        }
    }

    #[inline(always)]
    fn find_range(&self, addr: usize) -> Option<(&Range<T>, usize)> {
        let i = self.ranges.partition_point(|r| r.base <= addr);
        let range = self.ranges.get(i.checked_sub(1)?)?;
        let delta = addr - range.base;
        (addr < range.end && delta.is_multiple_of(STRIDE)).then_some((range, delta / STRIDE))
    }

    #[inline(always)]
    fn find_range_cached(
        &self,
        addr: usize,
        hint: &Cell<Option<usize>>,
    ) -> Option<(&Range<T>, usize)> {
        if let Some(i) = hint.get() {
            if let Some(range) = self.ranges.get(i) {
                if addr >= range.base && addr < range.end {
                    let delta = addr - range.base;
                    return delta
                        .is_multiple_of(STRIDE)
                        .then_some((range, delta / STRIDE));
                }
            }
        }
        let i = self.ranges.partition_point(|r| r.base <= addr);
        let idx = i.checked_sub(1)?;
        let range = self.ranges.get(idx)?;
        if addr < range.end {
            hint.set(Some(idx));
            let delta = addr - range.base;
            delta
                .is_multiple_of(STRIDE)
                .then_some((range, delta / STRIDE))
        } else {
            None
        }
    }

    #[inline]
    fn overlaps_any(&self, start: usize, end: usize) -> bool {
        let i = self.ranges.partition_point(|r| r.end <= start);
        self.ranges.get(i).is_some_and(|r| r.base < end)
    }

    #[inline]
    pub(super) fn contains(&self, addr: usize) -> bool {
        self.find_range(addr).is_some()
    }

    // Deferred destruction can keep even a CPU staging allocation mapped.
    // Copies made earlier own their records. A later copy from this storage
    // cannot use either the old record or the raw encoding fallback.
    pub(super) fn release(&mut self, base: usize) {
        if let Ok(i) = self.ranges.binary_search_by_key(&base, |r| r.base) {
            let range = &mut self.ranges[i];
            range.released = true;
            *range.total.get_mut() = 0;
            for page in &mut range.pages {
                if page.mask.swap(0, Ordering::Release) != 0 {
                    *page.slots.get_mut().unwrap() = None;
                }
            }
        }
    }

    pub(super) fn forget(&mut self, base: usize) {
        if let Ok(i) = self.ranges.binary_search_by_key(&base, |r| r.base) {
            self.ranges.remove(i);
        }
    }

    pub(super) fn invalidate(&self, addr: usize, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let start = addr.saturating_sub(STRIDE - 1);
        let end = addr.saturating_add(bytes);
        let first_range = self.ranges.partition_point(|r| r.end <= start);
        for r in &self.ranges[first_range..] {
            if r.base >= end {
                break;
            }
            if r.total.load(Ordering::Acquire) == 0 {
                continue;
            }
            let lo = start.max(r.base);
            let hi = end.min(r.end);
            let first_idx = (lo - r.base).div_ceil(STRIDE);
            let last_excl = (hi - r.base).div_ceil(STRIDE).min(r.count);
            if first_idx >= last_excl {
                continue;
            }
            let first_page = first_idx / PAGE_SLOTS;
            let last_page = (last_excl - 1) / PAGE_SLOTS;
            for p in first_page..=last_page {
                let page = &r.pages[p];
                let p_base = p * PAGE_SLOTS;
                let s_lo = first_idx.saturating_sub(p_base);
                let s_hi = (last_excl - p_base).min(PAGE_SLOTS);
                let bits = range_mask(s_lo, s_hi - s_lo);
                if (page.mask.load(Ordering::Acquire) & bits) == 0 {
                    continue;
                }
                let mut guard = page.slots.lock().unwrap();
                let old = page.mask.load(Ordering::Relaxed);
                let mut rem = old & bits;
                if rem != 0 {
                    if let Some(arr) = guard.as_mut() {
                        while rem != 0 {
                            let k = rem.trailing_zeros() as usize;
                            rem &= rem - 1;
                            arr[k] = None;
                        }
                    }
                    commit_mask(&page.mask, &r.total, old, old & !bits);
                }
            }
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.ranges.iter().all(|r| {
            r.total.load(Ordering::Acquire) == 0
                && r.pages.iter().all(|p| p.mask.load(Ordering::Acquire) == 0)
        })
    }
}

impl<T: Copy> Heaps<T> {
    // Caller has checked contains() before constructing the fact.
    #[cfg(test)]
    pub(super) fn put(&self, dst: usize, bytes: Entry, fact: Result<T, &'static str>) {
        let (r, idx) = self.find_range(dst).expect("slot outside registered heap");
        let page = &r.pages[idx / PAGE_SLOTS];
        let mut guard = page.slots.lock().unwrap();
        set_slot(
            page,
            &r.total,
            &mut guard,
            idx % PAGE_SLOTS,
            Some(Write { bytes, fact }),
        );
    }

    /// Write `bytes` to `dst` and record its provenance atomically under the
    /// destination page lock when `dst` falls in a registered heap.
    ///
    /// # Safety
    /// `dst` must be valid for an exclusive unaligned `Entry` write.
    #[inline]
    pub(super) unsafe fn write_and_put(
        &self,
        dst: usize,
        bytes: Entry,
        make: impl FnOnce() -> Result<T, &'static str>,
    ) -> bool {
        if let Some((r, idx)) = self.find_range(dst) {
            let page = &r.pages[idx / PAGE_SLOTS];
            let mut guard = page.slots.lock().unwrap();
            unsafe { (dst as *mut Entry).write_unaligned(bytes) };
            let fact = make();
            set_slot(
                page,
                &r.total,
                &mut guard,
                idx % PAGE_SLOTS,
                Some(Write { bytes, fact }),
            );
            true
        } else {
            unsafe { (dst as *mut Entry).write_unaligned(bytes) };
            false
        }
    }

    /// Write `bytes` to `dst` and clear any existing provenance entry when `dst`
    /// falls in a registered slot with a recorded provenance bit. Skips the
    /// page lock when that bit is clear.
    ///
    /// # Safety
    /// `dst` must be valid for an exclusive unaligned `Entry` write.
    #[inline]
    pub(super) unsafe fn write_and_clear_cached(
        &self,
        dst: usize,
        bytes: Entry,
        hint: &Cell<Option<usize>>,
    ) {
        if let Some((r, idx)) = self.find_range_cached(dst, hint) {
            let page = &r.pages[idx / PAGE_SLOTS];
            let bit = 1u64 << (idx % PAGE_SLOTS);
            if (page.mask.load(Ordering::Acquire) & bit) != 0 {
                let mut guard = page.slots.lock().unwrap();
                unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                clear_mask(page, &r.total, &mut guard, bit);
                return;
            }
        }
        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
    }

    // Move in memmove order. Check the actual source while it is still
    // readable, so a damaged copy can never recover its old provenance.
    pub(super) unsafe fn copy(&self, dst: usize, src: usize, count: usize) {
        let (dh, sh) = (Cell::new(None), Cell::new(None));
        unsafe { self.copy_cached(dst, src, count, &dh, &sh) };
    }

    /// Same contract as [`copy`], reusing caller-owned range index hints across
    /// a batch held under a single `LIVE.read()` guard.
    pub(super) unsafe fn copy_cached(
        &self,
        dst: usize,
        src: usize,
        count: usize,
        dst_hint: &Cell<Option<usize>>,
        src_hint: &Cell<Option<usize>>,
    ) {
        if count == 0 || dst == src {
            return;
        }
        let Some(span) = count.checked_mul(STRIDE) else {
            return;
        };
        let dst_end = dst.saturating_add(span);
        let src_end = src.saturating_add(span);
        let dst_hit = self
            .find_range_cached(dst, dst_hint)
            .filter(|(r, _)| dst.checked_add(span).is_some_and(|e| e <= r.end));
        let Some((dr, d0)) = dst_hit else {
            if !self.overlaps_any(dst, dst_end) {
                unsafe { copy_raw_entries(dst, src, count) };
            } else {
                unsafe { self.copy_per_slot(dst, src, count) };
            }
            return;
        };
        let forward = dst <= src;
        let src_hit = self
            .find_range_cached(src, src_hint)
            .filter(|(r, _)| src.checked_add(span).is_some_and(|e| e <= r.end));
        match src_hit {
            Some((sr, s0)) if !sr.released => {
                if count == 1 {
                    let doff = d0 % PAGE_SLOTS;
                    let soff = s0 % PAGE_SLOTS;
                    let d_page = &dr.pages[d0 / PAGE_SLOTS];
                    let s_page = &sr.pages[s0 / PAGE_SLOTS];
                    let d_bit = 1u64 << doff;
                    let s_bit = 1u64 << soff;
                    let d_hit = (d_page.mask.load(Ordering::Acquire) & d_bit) != 0;
                    let s_hit = (s_page.mask.load(Ordering::Acquire) & s_bit) != 0;
                    if !d_hit && !s_hit {
                        let bytes = unsafe { (src as *const Entry).read_unaligned() };
                        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                        return;
                    }
                    if !s_hit && !std::ptr::eq(d_page, s_page) {
                        let mut gd = d_page.slots.lock().unwrap();
                        let bytes = unsafe { (src as *const Entry).read_unaligned() };
                        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                        clear_mask(d_page, &dr.total, &mut gd, d_bit);
                        return;
                    }
                    match lock_pair(d_page, s_page) {
                        LockedPair::Same(mut g) => {
                            let bytes = unsafe { (src as *const Entry).read_unaligned() };
                            unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                            let val =
                                copy_entry_bytes(bytes, g.as_ref().and_then(|a| a[soff]));
                            set_slot(d_page, &dr.total, &mut g, doff, val);
                        }
                        LockedPair::Diff(mut gd, gs) => {
                            let bytes = unsafe { (src as *const Entry).read_unaligned() };
                            unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                            let s_old = s_page.mask.load(Ordering::Relaxed);
                            let d_old = d_page.mask.load(Ordering::Relaxed);
                            if (s_old & s_bit) != 0 {
                                let s_arr = gs.as_deref().unwrap();
                                let d_arr = gd.get_or_insert_with(alloc_slots);
                                copy_present_slot(&mut d_arr[doff], &s_arr[soff], bytes);
                                commit_mask(&d_page.mask, &dr.total, d_old, d_old | d_bit);
                            } else if (d_old & d_bit) != 0 {
                                if let Some(d_arr) = gd.as_mut() {
                                    d_arr[doff] = None;
                                }
                                commit_mask(&d_page.mask, &dr.total, d_old, d_old & !d_bit);
                            }
                        }
                    }
                    return;
                }
                if dr.total.load(Ordering::Acquire) == 0 && sr.total.load(Ordering::Acquire) == 0 {
                    unsafe { copy_raw_entries(dst, src, count) };
                    return;
                }
                let mut cursor = if forward { 0 } else { count };
                while if forward { cursor < count } else { cursor > 0 } {
                    let (start, chunk, next) = next_run(cursor, count, d0, s0, forward);
                    cursor = next;
                    let dp = (d0 + start) / PAGE_SLOTS;
                    let doff = (d0 + start) % PAGE_SLOTS;
                    let sp = (s0 + start) / PAGE_SLOTS;
                    let soff = (s0 + start) % PAGE_SLOTS;
                    let d_page = &dr.pages[dp];
                    let s_page = &sr.pages[sp];
                    let d_bits = range_mask(doff, chunk);
                    let s_bits = range_mask(soff, chunk);
                    let d_hit = (d_page.mask.load(Ordering::Acquire) & d_bits) != 0;
                    let s_hit = (s_page.mask.load(Ordering::Acquire) & s_bits) != 0;
                    if !d_hit && !s_hit {
                        unsafe {
                            copy_raw_entries(dst + start * STRIDE, src + start * STRIDE, chunk);
                        }
                        continue;
                    }
                    if !s_hit && !std::ptr::eq(d_page, s_page) {
                        let mut gd = d_page.slots.lock().unwrap();
                        unsafe {
                            copy_raw_entries(dst + start * STRIDE, src + start * STRIDE, chunk);
                        }
                        clear_mask(d_page, &dr.total, &mut gd, d_bits);
                        continue;
                    }
                    match lock_pair(d_page, s_page) {
                        LockedPair::Same(mut g) => {
                            let old = d_page.mask.load(Ordering::Relaxed);
                            let Some(arr) = g.as_mut().filter(|_| (old & (d_bits | s_bits)) != 0)
                            else {
                                unsafe {
                                    copy_raw_entries(
                                        dst + start * STRIDE,
                                        src + start * STRIDE,
                                        chunk,
                                    )
                                };
                                continue;
                            };
                            let mut new = old;
                            for step in 0..chunk {
                                let k = if forward { step } else { chunk - 1 - step };
                                let i = start + k;
                                let from = src + i * STRIDE;
                                let to = dst + i * STRIDE;
                                let bytes = unsafe { (from as *const Entry).read_unaligned() };
                                unsafe { (to as *mut Entry).write_unaligned(bytes) };
                                let val = copy_entry_bytes(bytes, arr[soff + k]);
                                arr[doff + k] = val;
                                let bit = 1u64 << (doff + k);
                                if val.is_some() {
                                    new |= bit;
                                } else {
                                    new &= !bit;
                                }
                            }
                            commit_mask(&d_page.mask, &dr.total, old, new);
                        }
                        LockedPair::Diff(mut gd, gs) => {
                            let s_old = s_page.mask.load(Ordering::Relaxed);
                            let d_old = d_page.mask.load(Ordering::Relaxed);
                            let s_rem = s_old & s_bits;
                            let d_rem = d_old & d_bits;
                            if s_rem == 0 && d_rem == 0 {
                                unsafe {
                                    copy_raw_entries(
                                        dst + start * STRIDE,
                                        src + start * STRIDE,
                                        chunk,
                                    )
                                };
                                continue;
                            }
                            if s_rem == 0 {
                                unsafe {
                                    copy_raw_entries(
                                        dst + start * STRIDE,
                                        src + start * STRIDE,
                                        chunk,
                                    )
                                };
                                clear_mask(d_page, &dr.total, &mut gd, d_bits);
                                continue;
                            }
                            let d_base = dst + start * STRIDE;
                            let s_base = src + start * STRIDE;
                            // Distinct registered pages never overlap, so copy the raw
                            // 24-byte descriptors once, then update only tracked slots
                            // while verifying against the bytes that landed in `dst`.
                            unsafe { copy_disjoint_entries(d_base, s_base, chunk) };
                            let s_shifted = (s_rem >> soff) << doff;
                            let d_arr = gd.get_or_insert_with(alloc_slots);
                            let mut d_clear = d_rem & !s_shifted;
                            while d_clear != 0 {
                                let di = d_clear.trailing_zeros() as usize;
                                d_clear &= d_clear - 1;
                                // SAFETY: `d_clear` is a subset of `range_mask(doff, chunk)`.
                                unsafe { *d_arr.get_unchecked_mut(di) = None };
                            }
                            let s_arr = gs.as_deref().unwrap();
                            let mut s_iter = s_rem;
                            while s_iter != 0 {
                                let si = s_iter.trailing_zeros() as usize;
                                s_iter &= s_iter - 1;
                                let k = si - soff;
                                let di = doff + k;
                                let bytes = unsafe {
                                    ((d_base + k * STRIDE) as *const Entry).read_unaligned()
                                };
                                // SAFETY: `si` lies in `soff..soff + chunk <= PAGE_SLOTS`
                                // and `di` lies in `doff..doff + chunk <= PAGE_SLOTS`.
                                unsafe {
                                    copy_present_slot(
                                        d_arr.get_unchecked_mut(di),
                                        s_arr.get_unchecked(si),
                                        bytes,
                                    );
                                }
                            }
                            let d_new = (d_old & !d_bits) | s_shifted;
                            commit_mask(&d_page.mask, &dr.total, d_old, d_new);
                        }
                    }
                }
            }
            Some(_) => {
                // Source lies inside a single released heap.
                let mut cursor = if forward { 0 } else { count };
                while if forward { cursor < count } else { cursor > 0 } {
                    let (start, chunk, next) = next_dst_run(cursor, count, d0, forward);
                    cursor = next;
                    let dp = (d0 + start) / PAGE_SLOTS;
                    let doff = (d0 + start) % PAGE_SLOTS;
                    let d_page = &dr.pages[dp];
                    let mut gd = d_page.slots.lock().unwrap();
                    let d_arr = gd.get_or_insert_with(alloc_slots);
                    let d_old = d_page.mask.load(Ordering::Relaxed);
                    for step in 0..chunk {
                        let k = if forward { step } else { chunk - 1 - step };
                        let i = start + k;
                        let from = src + i * STRIDE;
                        let to = dst + i * STRIDE;
                        let bytes = unsafe { (from as *const Entry).read_unaligned() };
                        unsafe { (to as *mut Entry).write_unaligned(bytes) };
                        d_arr[doff + k] = Some(Write {
                            bytes,
                            fact: Err(RELEASED_SRC_ERR),
                        });
                    }
                    commit_mask(&d_page.mask, &dr.total, d_old, d_old | range_mask(doff, chunk));
                }
            }
            None if !self.overlaps_any(src, src_end) => {
                if dr.total.load(Ordering::Acquire) == 0 {
                    unsafe { copy_raw_entries(dst, src, count) };
                    return;
                }
                let mut cursor = if forward { 0 } else { count };
                while if forward { cursor < count } else { cursor > 0 } {
                    let (start, chunk, next) = next_dst_run(cursor, count, d0, forward);
                    cursor = next;
                    let dp = (d0 + start) / PAGE_SLOTS;
                    let doff = (d0 + start) % PAGE_SLOTS;
                    let d_page = &dr.pages[dp];
                    let d_bits = range_mask(doff, chunk);
                    if (d_page.mask.load(Ordering::Acquire) & d_bits) == 0 {
                        unsafe {
                            copy_raw_entries(dst + start * STRIDE, src + start * STRIDE, chunk);
                        }
                        continue;
                    }
                    let mut gd = d_page.slots.lock().unwrap();
                    unsafe {
                        copy_raw_entries(dst + start * STRIDE, src + start * STRIDE, chunk);
                    }
                    clear_mask(d_page, &dr.total, &mut gd, d_bits);
                }
            }
            None => unsafe { self.copy_per_slot(dst, src, count) },
        }
    }

    unsafe fn copy_per_slot(&self, dst: usize, src: usize, count: usize) {
        for n in 0..count {
            let off = if dst > src { count - n - 1 } else { n } * STRIDE;
            let (to, from) = (dst + off, src + off);
            let Some((dr, di)) = self.find_range(to) else {
                let bytes = unsafe { (from as *const Entry).read_unaligned() };
                unsafe { (to as *mut Entry).write_unaligned(bytes) };
                continue;
            };
            let d_page = &dr.pages[di / PAGE_SLOTS];
            let doff = di % PAGE_SLOTS;
            match self.find_range(from) {
                Some((sr, si)) if !sr.released => {
                    let s_page = &sr.pages[si / PAGE_SLOTS];
                    let soff = si % PAGE_SLOTS;
                    match lock_pair(d_page, s_page) {
                        LockedPair::Same(mut g) => {
                            let bytes = unsafe { (from as *const Entry).read_unaligned() };
                            unsafe { (to as *mut Entry).write_unaligned(bytes) };
                            let val =
                                copy_entry_bytes(bytes, g.as_ref().and_then(|a| a[soff]));
                            set_slot(d_page, &dr.total, &mut g, doff, val);
                        }
                        LockedPair::Diff(mut gd, gs) => {
                            let bytes = unsafe { (from as *const Entry).read_unaligned() };
                            unsafe { (to as *mut Entry).write_unaligned(bytes) };
                            let val =
                                copy_entry_bytes(bytes, gs.as_ref().and_then(|a| a[soff]));
                            set_slot(d_page, &dr.total, &mut gd, doff, val);
                        }
                    }
                }
                Some(_) => {
                    let mut gd = d_page.slots.lock().unwrap();
                    let bytes = unsafe { (from as *const Entry).read_unaligned() };
                    unsafe { (to as *mut Entry).write_unaligned(bytes) };
                    set_slot(
                        d_page,
                        &dr.total,
                        &mut gd,
                        doff,
                        Some(Write {
                            bytes,
                            fact: Err(RELEASED_SRC_ERR),
                        }),
                    );
                }
                None => {
                    let mut gd = d_page.slots.lock().unwrap();
                    let bytes = unsafe { (from as *const Entry).read_unaligned() };
                    unsafe { (to as *mut Entry).write_unaligned(bytes) };
                    set_slot(d_page, &dr.total, &mut gd, doff, None);
                }
            }
        }
    }
}

impl<T: Clone> Heaps<T> {
    pub(super) fn recorded(&self, addr: usize) -> Result<Option<(T, Entry)>, &'static str> {
        let Some((r, idx)) = self.find_range(addr) else {
            return Ok(None);
        };
        let page = &r.pages[idx / PAGE_SLOTS];
        if (page.mask.load(Ordering::Acquire) & (1u64 << (idx % PAGE_SLOTS))) == 0 {
            return Ok(None);
        }
        let guard = page.slots.lock().unwrap();
        let Some(w) = guard.as_ref().and_then(|a| a[idx % PAGE_SLOTS].as_ref()) else {
            return Ok(None);
        };
        if r.released {
            return Err(RELEASED_OWNER_ERR);
        }
        let fact = w.fact.as_ref().map_err(|&e| e)?.clone();
        Ok(Some((fact, w.bytes)))
    }

    pub(super) fn get(&self, addr: usize, bytes: Entry) -> Result<Option<T>, &'static str> {
        let Some((fact, original)) = self.recorded(addr)? else {
            return Ok(None);
        };
        if original != bytes {
            return Err(LIVE_MISMATCH_ERR);
        }
        Ok(Some(fact))
    }

    /// Visit only recorded writes in `[start, end)`, in slot order, verifying
    /// live slot bytes atomically under each page lock. Unwritten memory has no
    /// proof and is skipped without locking empty pages.
    ///
    /// # Safety
    /// Every registered slot intersecting `[start, end)` must belong to a live,
    /// pinned heap readable while `LIVE.read()` is held.
    pub(super) unsafe fn written_checked(
        &self,
        start: usize,
        end: usize,
    ) -> Vec<(usize, Result<(T, Entry), &'static str>)> {
        let mut out = Vec::new();
        let first_range = self.ranges.partition_point(|r| r.end <= start);
        for r in &self.ranges[first_range..] {
            if r.base >= end {
                break;
            }
            if r.total.load(Ordering::Acquire) == 0 {
                continue;
            }
            let lo = start.max(r.base);
            let hi = end.min(r.end);
            let first_idx = (lo - r.base).div_ceil(STRIDE);
            let last_excl = (hi - r.base).div_ceil(STRIDE).min(r.count);
            if first_idx >= last_excl {
                continue;
            }
            let first_page = first_idx / PAGE_SLOTS;
            let last_page = (last_excl - 1) / PAGE_SLOTS;
            for p in first_page..=last_page {
                let page = &r.pages[p];
                let p_base = p * PAGE_SLOTS;
                let s_lo = first_idx.saturating_sub(p_base);
                let s_hi = (last_excl - p_base).min(PAGE_SLOTS);
                let bits = range_mask(s_lo, s_hi - s_lo);
                if (page.mask.load(Ordering::Acquire) & bits) == 0 {
                    continue;
                }
                let guard = page.slots.lock().unwrap();
                let mut rem = page.mask.load(Ordering::Relaxed) & bits;
                let Some(arr) = guard.as_ref().filter(|_| rem != 0) else {
                    continue;
                };
                while rem != 0 {
                    let off = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    let Some(w) = arr[off].as_ref() else {
                        continue;
                    };
                    let addr = r.base + (p_base + off) * STRIDE;
                    let actual = unsafe { (addr as *const Entry).read_unaligned() };
                    let entry = if actual != w.bytes {
                        Err(LIVE_MISMATCH_ERR)
                    } else {
                        w.fact.clone().map(|f| (f, w.bytes))
                    };
                    out.push((addr, entry));
                }
            }
        }
        out
    }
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
        assert!(!h.contains(base + 1) && !h.contains(end));
        for i in [0, 1, 3, 4] {
            h.put(base + i * STRIDE, memory[i], Ok(i));
        }
        unsafe { h.copy(base + STRIDE, base, 4) };
        for i in [0, 1, 3] {
            assert_eq!(h.get(base + (i + 1) * STRIDE, memory[i + 1]), Ok(Some(i)));
        }
        assert_eq!(h.get(base + 3 * STRIDE, memory[3]), Ok(None));
        unsafe { h.copy(base, base + STRIDE, 4) };
        assert_eq!(h.get(base + 2 * STRIDE, memory[2]), Ok(None));
        assert_eq!(h.get(base, memory[0]), Ok(Some(0)));
        h.forget(base);
        assert!(!h.contains(base));
        h.register(base, memory.len());
        assert!(h.is_empty());
    }

    #[test]
    fn cross_page_overlap_and_invalidate_preserve_provenance() {
        let n = PAGE_SLOTS * 2 + 16;
        let mut memory = vec![[0u8; STRIDE]; n];
        for (i, slot) in memory.iter_mut().enumerate() {
            slot[0] = (i & 0xff) as u8;
            slot[1] = (i >> 8) as u8;
        }
        let base = memory.as_mut_ptr() as usize;
        let mut h = Heaps::default();
        h.register(base, n);
        let at = |i: usize| base + i * STRIDE;
        for i in [PAGE_SLOTS - 2, PAGE_SLOTS - 1, PAGE_SLOTS, PAGE_SLOTS + 2] {
            h.put(at(i), memory[i], Ok(i));
        }
        // Backward overlapping copy across page boundary (dst > src).
        unsafe { h.copy(at(PAGE_SLOTS - 1), at(PAGE_SLOTS - 2), 6) };
        assert_eq!(h.get(at(PAGE_SLOTS - 1), memory[PAGE_SLOTS - 1]), Ok(Some(PAGE_SLOTS - 2)));
        assert_eq!(h.get(at(PAGE_SLOTS), memory[PAGE_SLOTS]), Ok(Some(PAGE_SLOTS - 1)));
        assert_eq!(h.get(at(PAGE_SLOTS + 1), memory[PAGE_SLOTS + 1]), Ok(Some(PAGE_SLOTS)));
        assert_eq!(h.get(at(PAGE_SLOTS + 2), memory[PAGE_SLOTS + 2]), Ok(None));
        assert_eq!(h.get(at(PAGE_SLOTS + 3), memory[PAGE_SLOTS + 3]), Ok(Some(PAGE_SLOTS + 2)));

        // Forward overlapping copy back across page boundary (dst < src).
        unsafe { h.copy(at(PAGE_SLOTS - 2), at(PAGE_SLOTS - 1), 6) };
        let written = unsafe { h.written_checked(at(PAGE_SLOTS - 3), at(PAGE_SLOTS + 5)) };
        let got: Vec<(usize, Result<usize, &str>)> = written
            .into_iter()
            .map(|(a, r)| ((a - base) / STRIDE, r.map(|(v, _)| v)))
            .collect();
        assert_eq!(
            got,
            vec![
                (PAGE_SLOTS - 2, Ok(PAGE_SLOTS - 2)),
                (PAGE_SLOTS - 1, Ok(PAGE_SLOTS - 1)),
                (PAGE_SLOTS, Ok(PAGE_SLOTS)),
                (PAGE_SLOTS + 2, Ok(PAGE_SLOTS + 2)),
            ]
        );

        // Partial byte invalidation straddling slot boundary erases both slots.
        h.invalidate(at(PAGE_SLOTS) - 1, 2);
        assert_eq!(h.get(at(PAGE_SLOTS - 1), memory[PAGE_SLOTS - 1]), Ok(None));
        assert_eq!(h.get(at(PAGE_SLOTS), memory[PAGE_SLOTS]), Ok(None));
        assert_eq!(h.get(at(PAGE_SLOTS + 2), memory[PAGE_SLOTS + 2]), Ok(Some(PAGE_SLOTS + 2)));

        // Corrupted live byte causes copy error and written_checked mismatch.
        memory[PAGE_SLOTS + 2][2] ^= 1;
        unsafe { h.copy(at(PAGE_SLOTS + 10), at(PAGE_SLOTS + 2), 1) };
        assert!(h.get(at(PAGE_SLOTS + 10), memory[PAGE_SLOTS + 10]).is_err());
        let bad = unsafe { h.written_checked(at(PAGE_SLOTS + 2), at(PAGE_SLOTS + 3)) };
        assert_eq!(bad.len(), 1);
        assert!(bad[0].1.is_err());
    }

    #[test]
    fn untracked_slot_copy_next_to_tracked_slot_and_total_counter() {
        let mut memory = [[0u8; STRIDE]; PAGE_SLOTS];
        for (i, slot) in memory.iter_mut().enumerate() {
            slot[0] = i as u8 + 10;
        }
        let mut other = [[0x5au8; STRIDE]; 4];
        let base = memory.as_mut_ptr() as usize;
        let obase = other.as_mut_ptr() as usize;
        let at = |i: usize| base + i * STRIDE;
        let mut h = Heaps::default();
        h.register(base, PAGE_SLOTS);
        h.put(at(0), memory[0], Ok(42usize));
        h.put(at(PAGE_SLOTS - 1), memory[PAGE_SLOTS - 1], Ok(99usize));
        assert_eq!(h.ranges[0].total.load(Ordering::Acquire), 2);
        // Copy untracked slots 1..3 -> 4..6 inside the same partially-occupied page.
        unsafe { h.copy(at(4), at(1), 2) };
        assert_eq!(memory[4][0], 11);
        assert_eq!(memory[5][0], 12);
        assert_eq!(h.get(at(4), memory[4]), Ok(None));
        assert_eq!(h.get(at(0), memory[0]), Ok(Some(42)));
        assert_eq!(h.ranges[0].total.load(Ordering::Acquire), 2);
        // Overwrite tracked slot 0 with an untracked slot from the same page, and 63 from outside.
        unsafe { h.copy(at(0), at(2), 1) };
        unsafe { h.copy(at(PAGE_SLOTS - 1), obase, 1) };
        assert_eq!(memory[0][0], 12);
        assert_eq!(memory[PAGE_SLOTS - 1][0], 0x5a);
        assert!(h.is_empty());
        // Full-page (64-slot) clear mask boundary check.
        h.put(at(0), memory[0], Ok(1));
        h.put(at(63), memory[63], Ok(2));
        h.invalidate(base, PAGE_SLOTS * STRIDE);
        assert!(h.is_empty());
    }

    #[test]
    fn diff_page_sparse_copy_clears_overwritten_and_detects_mismatch() {
        let mut src_mem = [[0u8; STRIDE]; PAGE_SLOTS];
        let mut dst_mem = [[0u8; STRIDE]; PAGE_SLOTS];
        for i in 0..PAGE_SLOTS {
            src_mem[i][0] = i as u8 + 1;
            dst_mem[i][0] = 0x80 | (i as u8);
        }
        let sbase = src_mem.as_mut_ptr() as usize;
        let dbase = dst_mem.as_mut_ptr() as usize;
        let sat = |i: usize| sbase + i * STRIDE;
        let dat = |i: usize| dbase + i * STRIDE;
        let mut h = Heaps::default();
        h.register(sbase, PAGE_SLOTS);
        h.register(dbase, PAGE_SLOTS);
        // Track sparse source slots 2, 7, 15 (corrupting slot 7 live bytes).
        h.put(sat(2), src_mem[2], Ok(102usize));
        h.put(sat(7), src_mem[7], Ok(107usize));
        h.put(sat(15), src_mem[15], Ok(115usize));
        unsafe { *((sat(7) + 1) as *mut u8) ^= 0xff };
        // Track destination slots 10 (outside), 11 (overwritten by untracked), 13 (overwritten by tracked 2),
        // 20 (overwritten by untracked), and 30 (outside).
        h.put(dat(10), dst_mem[10], Ok(210usize));
        h.put(dat(11), dst_mem[11], Ok(211usize));
        h.put(dat(13), dst_mem[13], Ok(213usize));
        h.put(dat(20), dst_mem[20], Ok(220usize));
        h.put(dat(30), dst_mem[30], Ok(230usize));
        // Copy 18 slots: src[1..19] -> dst[12..30] (shifted by +11, distinct pages/heaps).
        unsafe { h.copy(dat(12), sat(1), 18) };
        assert_eq!(dst_mem[12][0], 2);
        assert_eq!(dst_mem[29][0], 19);
        assert_eq!(h.get(dat(10), dst_mem[10]), Ok(Some(210)));
        assert_eq!(h.get(dat(11), dst_mem[11]), Ok(Some(211)));
        assert_eq!(h.get(dat(13), dst_mem[13]), Ok(Some(102)));
        assert!(h.get(dat(18), dst_mem[18]).is_err());
        assert_eq!(h.get(dat(20), dst_mem[20]), Ok(None));
        assert_eq!(h.get(dat(26), dst_mem[26]), Ok(Some(115)));
        assert_eq!(h.get(dat(30), dst_mem[30]), Ok(Some(230)));
        assert_eq!(h.ranges.iter().find(|r| r.base == dbase).unwrap().total.load(Ordering::Acquire), 6);
        // Copy a single tracked slot (count == 1) and a single untracked overwrite across heaps.
        unsafe { h.copy(dat(0), sat(2), 1) };
        assert_eq!(h.get(dat(0), dst_mem[0]), Ok(Some(102)));
        unsafe { h.copy(dat(0), sat(3), 1) };
        assert_eq!(h.get(dat(0), dst_mem[0]), Ok(None));
        assert_eq!(h.ranges.iter().find(|r| r.base == dbase).unwrap().total.load(Ordering::Acquire), 6);
        // `write_and_clear_cached` clears a tracked slot and leaves an untracked slot untouched.
        let hint = Cell::new(None);
        let fresh = [0x33u8; STRIDE];
        unsafe { h.write_and_clear_cached(dat(13), fresh, &hint) };
        assert_eq!(h.get(dat(13), fresh), Ok(None));
        unsafe { h.write_and_clear_cached(dat(14), fresh, &hint) };
        assert_eq!(h.get(dat(14), fresh), Ok(None));
        assert_eq!(h.ranges.iter().find(|r| r.base == dbase).unwrap().total.load(Ordering::Acquire), 5);
    }
}
