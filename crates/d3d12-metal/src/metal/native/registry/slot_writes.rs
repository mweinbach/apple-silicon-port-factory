//! Sparse CPU provenance shared by managed resource and sampler heaps.
//!
//! `LIVE` protects heap registration and retirement (`&mut self`), while each
//! fixed-size page carries its own mutex so concurrent `Create*View` and
//! `CopyDescriptorsSimple` calls proceed in parallel under `LIVE.read()`.
//! Copies own the immutable record, never the heap or a resource lifetime.
use crate::metal::views::Entry;
use std::sync::{
    atomic::{AtomicU16, Ordering},
    Mutex, MutexGuard,
};

const STRIDE: usize = size_of::<Entry>();
const PAGE_SLOTS: usize = 128;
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
    count: AtomicU16,
    slots: Mutex<Option<Box<SlotArray<T>>>>,
}

impl<T> Page<T> {
    fn new() -> Self {
        Self {
            count: AtomicU16::new(0),
            slots: Mutex::new(None),
        }
    }
}

struct Range<T> {
    base: usize,
    count: usize,
    end: usize,
    released: bool,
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

#[inline]
fn commit_count(count: &AtomicU16, delta: i32) {
    if delta != 0 {
        let c = count.load(Ordering::Relaxed);
        count.store((c as i32 + delta) as u16, Ordering::Release);
    }
}

#[inline]
fn replace_slot<T: Copy>(slot: &mut Option<Write<T>>, val: Option<Write<T>>) -> i32 {
    let was = slot.is_some() as i32;
    let now = val.is_some() as i32;
    *slot = val;
    now - was
}

#[inline]
fn set_slot_delta<T: Copy>(
    guard: &mut Option<Box<SlotArray<T>>>,
    off: usize,
    val: Option<Write<T>>,
) -> i32 {
    match val {
        Some(entry) => {
            let arr = guard.get_or_insert_with(alloc_slots);
            replace_slot(&mut arr[off], Some(entry))
        }
        None => {
            if let Some(arr) = guard.as_mut() {
                replace_slot(&mut arr[off], None)
            } else {
                0
            }
        }
    }
}

#[inline]
fn set_slot<T: Copy>(
    count: &AtomicU16,
    guard: &mut Option<Box<SlotArray<T>>>,
    off: usize,
    val: Option<Write<T>>,
) {
    commit_count(count, set_slot_delta(guard, off, val));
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
            pages,
        };
        match self.ranges.binary_search_by_key(&base, |r| r.base) {
            Ok(i) => self.ranges[i] = range,
            Err(i) => self.ranges.insert(i, range),
        }
    }

    #[inline]
    fn find_range(&self, addr: usize) -> Option<(&Range<T>, usize)> {
        let i = self.ranges.partition_point(|r| r.base <= addr);
        let range = self.ranges.get(i.checked_sub(1)?)?;
        let delta = addr - range.base;
        (addr < range.end && delta.is_multiple_of(STRIDE)).then_some((range, delta / STRIDE))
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
            for page in &mut range.pages {
                if page.count.swap(0, Ordering::Release) != 0 {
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
                if page.count.load(Ordering::Acquire) == 0 {
                    continue;
                }
                let p_base = p * PAGE_SLOTS;
                let s_lo = first_idx.saturating_sub(p_base);
                let s_hi = (last_excl - p_base).min(PAGE_SLOTS);
                let mut guard = page.slots.lock().unwrap();
                if let Some(arr) = guard.as_mut() {
                    let mut removed = 0i32;
                    for slot in &mut arr[s_lo..s_hi] {
                        if slot.take().is_some() {
                            removed -= 1;
                        }
                    }
                    commit_count(&page.count, removed);
                }
            }
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.ranges
            .iter()
            .all(|r| r.pages.iter().all(|p| p.count.load(Ordering::Acquire) == 0))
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
            &page.count,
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
                &page.count,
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
    /// falls in a registered, non-empty page. Skips the page lock when empty.
    ///
    /// # Safety
    /// `dst` must be valid for an exclusive unaligned `Entry` write.
    #[inline]
    pub(super) unsafe fn write_and_clear(&self, dst: usize, bytes: Entry) {
        if let Some((r, idx)) = self.find_range(dst) {
            let page = &r.pages[idx / PAGE_SLOTS];
            if page.count.load(Ordering::Acquire) != 0 {
                let mut guard = page.slots.lock().unwrap();
                unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                set_slot(&page.count, &mut guard, idx % PAGE_SLOTS, None);
                return;
            }
        }
        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
    }

    // Move in memmove order. Check the actual source while it is still
    // readable, so a damaged copy can never recover its old provenance.
    pub(super) unsafe fn copy(&self, dst: usize, src: usize, count: usize) {
        if count == 0 || dst == src {
            return;
        }
        let Some(span) = count.checked_mul(STRIDE) else {
            return;
        };
        let dst_end = dst.saturating_add(span);
        let src_end = src.saturating_add(span);
        let dst_hit = self
            .find_range(dst)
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
            .find_range(src)
            .filter(|(r, _)| src.checked_add(span).is_some_and(|e| e <= r.end));
        match src_hit {
            Some((sr, s0)) if !sr.released => {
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
                    if d_page.count.load(Ordering::Acquire) == 0
                        && s_page.count.load(Ordering::Acquire) == 0
                    {
                        unsafe {
                            copy_raw_entries(dst + start * STRIDE, src + start * STRIDE, chunk);
                        }
                        continue;
                    }
                    match lock_pair(d_page, s_page) {
                        LockedPair::Same(mut g) => {
                            let Some(arr) = g.as_mut().filter(|_| d_page.count.load(Ordering::Relaxed) != 0) else {
                                unsafe {
                                    copy_raw_entries(
                                        dst + start * STRIDE,
                                        src + start * STRIDE,
                                        chunk,
                                    )
                                };
                                continue;
                            };
                            let mut delta = 0i32;
                            for step in 0..chunk {
                                let k = if forward { step } else { chunk - 1 - step };
                                let i = start + k;
                                let from = src + i * STRIDE;
                                let to = dst + i * STRIDE;
                                let bytes = unsafe { (from as *const Entry).read_unaligned() };
                                unsafe { (to as *mut Entry).write_unaligned(bytes) };
                                let val = copy_entry_bytes(bytes, arr[soff + k]);
                                delta += replace_slot(&mut arr[doff + k], val);
                            }
                            commit_count(&d_page.count, delta);
                        }
                        LockedPair::Diff(mut gd, gs) => {
                            let s_non_empty = s_page.count.load(Ordering::Relaxed) != 0;
                            let d_non_empty = d_page.count.load(Ordering::Relaxed) != 0;
                            if !s_non_empty && !d_non_empty {
                                unsafe {
                                    copy_raw_entries(
                                        dst + start * STRIDE,
                                        src + start * STRIDE,
                                        chunk,
                                    )
                                };
                                continue;
                            }
                            if !s_non_empty {
                                unsafe {
                                    copy_raw_entries(
                                        dst + start * STRIDE,
                                        src + start * STRIDE,
                                        chunk,
                                    )
                                };
                                if let Some(d_arr) = gd.as_mut() {
                                    let mut delta = 0i32;
                                    for slot in &mut d_arr[doff..doff + chunk] {
                                        delta += replace_slot(slot, None);
                                    }
                                    commit_count(&d_page.count, delta);
                                }
                                continue;
                            }
                            let s_arr = gs.as_deref().unwrap();
                            let mut delta = 0i32;
                            if let Some(d_arr) = gd.as_mut() {
                                for k in 0..chunk {
                                    let i = start + k;
                                    let bytes = unsafe { ((src + i * STRIDE) as *const Entry).read_unaligned() };
                                    unsafe { ((dst + i * STRIDE) as *mut Entry).write_unaligned(bytes) };
                                    let val = copy_entry_bytes(bytes, s_arr[soff + k]);
                                    delta += replace_slot(&mut d_arr[doff + k], val);
                                }
                            } else {
                                for k in 0..chunk {
                                    let i = start + k;
                                    let bytes = unsafe { ((src + i * STRIDE) as *const Entry).read_unaligned() };
                                    unsafe { ((dst + i * STRIDE) as *mut Entry).write_unaligned(bytes) };
                                    let val = copy_entry_bytes(bytes, s_arr[soff + k]);
                                    if val.is_some() {
                                        delta += set_slot_delta(&mut gd, doff + k, val);
                                    }
                                }
                            }
                            commit_count(&d_page.count, delta);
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
                    let mut delta = 0i32;
                    for step in 0..chunk {
                        let k = if forward { step } else { chunk - 1 - step };
                        let i = start + k;
                        let from = src + i * STRIDE;
                        let to = dst + i * STRIDE;
                        let bytes = unsafe { (from as *const Entry).read_unaligned() };
                        unsafe { (to as *mut Entry).write_unaligned(bytes) };
                        delta += replace_slot(
                            &mut d_arr[doff + k],
                            Some(Write {
                                bytes,
                                fact: Err(RELEASED_SRC_ERR),
                            }),
                        );
                    }
                    commit_count(&d_page.count, delta);
                }
            }
            None if !self.overlaps_any(src, src_end) => {
                let mut cursor = if forward { 0 } else { count };
                while if forward { cursor < count } else { cursor > 0 } {
                    let (start, chunk, next) = next_dst_run(cursor, count, d0, forward);
                    cursor = next;
                    let dp = (d0 + start) / PAGE_SLOTS;
                    let doff = (d0 + start) % PAGE_SLOTS;
                    let d_page = &dr.pages[dp];
                    let mut gd = d_page.slots.lock().unwrap();
                    unsafe {
                        copy_raw_entries(dst + start * STRIDE, src + start * STRIDE, chunk);
                    }
                    if d_page.count.load(Ordering::Relaxed) != 0 {
                        if let Some(d_arr) = gd.as_mut() {
                            let mut delta = 0i32;
                            for slot in &mut d_arr[doff..doff + chunk] {
                                delta += replace_slot(slot, None);
                            }
                            commit_count(&d_page.count, delta);
                        }
                    }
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
                            set_slot(&d_page.count, &mut g, doff, val);
                        }
                        LockedPair::Diff(mut gd, gs) => {
                            let bytes = unsafe { (from as *const Entry).read_unaligned() };
                            unsafe { (to as *mut Entry).write_unaligned(bytes) };
                            let val =
                                copy_entry_bytes(bytes, gs.as_ref().and_then(|a| a[soff]));
                            set_slot(&d_page.count, &mut gd, doff, val);
                        }
                    }
                }
                Some(_) => {
                    let mut gd = d_page.slots.lock().unwrap();
                    let bytes = unsafe { (from as *const Entry).read_unaligned() };
                    unsafe { (to as *mut Entry).write_unaligned(bytes) };
                    set_slot(
                        &d_page.count,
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
                    set_slot(&d_page.count, &mut gd, doff, None);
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
        if page.count.load(Ordering::Acquire) == 0 {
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
                if page.count.load(Ordering::Acquire) == 0 {
                    continue;
                }
                let p_base = p * PAGE_SLOTS;
                let s_lo = first_idx.saturating_sub(p_base);
                let s_hi = (last_excl - p_base).min(PAGE_SLOTS);
                let guard = page.slots.lock().unwrap();
                let Some(arr) = guard.as_ref() else {
                    continue;
                };
                for (k, slot) in arr[s_lo..s_hi].iter().enumerate() {
                    let Some(w) = slot.as_ref() else {
                        continue;
                    };
                    let addr = r.base + (p_base + s_lo + k) * STRIDE;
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
}
