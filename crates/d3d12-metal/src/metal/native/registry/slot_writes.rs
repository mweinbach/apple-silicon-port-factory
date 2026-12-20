//! Sparse CPU provenance shared by managed resource and sampler heaps.
//!
//! `LIVE` protects heap registration and retirement (`&mut self`), while each
//! fixed-size 64-slot page carries an inline atomic spinlock so concurrent
//! `Create*View` and `CopyDescriptorsSimple` calls proceed in parallel under
//! `LIVE.read()` without `pthread_mutex` calls.
//! Copies own the immutable record, never the heap or a resource lifetime.
use crate::metal::views::Entry;
use std::{
    cell::{Cell, UnsafeCell},
    marker::PhantomData,
    ops::{Deref, DerefMut},
    sync::{
        atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard, OnceLock,
    },
};

const STRIDE: usize = size_of::<Entry>();
const PAGE_SLOTS: usize = 64;
const RELEASED_SRC_ERR: &str = "copied from a released descriptor heap";
const RELEASED_OWNER_ERR: &str = "D3D owner was released before submission";
const COPY_MISMATCH_ERR: &str = "copied descriptor bytes disagree with the recorded write";
const LIVE_MISMATCH_ERR: &str = "live descriptor bytes disagree with the recorded write";

const ERR_RELEASED_SRC: u16 = 0;
const ERR_COPY_MISMATCH: u16 = 1;

static EXTRA_ERRS: OnceLock<Mutex<Vec<&'static str>>> = OnceLock::new();

#[cold]
#[inline(never)]
fn intern_err(msg: &'static str) -> u16 {
    if msg == RELEASED_SRC_ERR {
        return ERR_RELEASED_SRC;
    }
    if msg == COPY_MISMATCH_ERR {
        return ERR_COPY_MISMATCH;
    }
    let mut table = EXTRA_ERRS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap();
    if let Some(pos) = table.iter().position(|&s| s == msg) {
        return (pos + 2) as u16;
    }
    let idx = table.len() + 2;
    assert!(idx <= u16::MAX as usize, "slot_writes error table exhausted");
    table.push(msg);
    idx as u16
}

#[cold]
#[inline(never)]
fn resolve_err(id: u16) -> &'static str {
    match id {
        ERR_RELEASED_SRC => RELEASED_SRC_ERR,
        ERR_COPY_MISMATCH => COPY_MISMATCH_ERR,
        _ => EXTRA_ERRS
            .get()
            .expect("slot_writes error table initialized")
            .lock()
            .unwrap()[(id - 2) as usize],
    }
}

type Fact<T> = Result<T, &'static str>;

#[derive(Clone, Copy)]
enum StoredFact<T> {
    Ok(T),
    Err(u16),
}

impl<T> StoredFact<T> {
    #[inline(always)]
    fn from_fact(fact: Fact<T>) -> Self {
        match fact {
            Ok(v) => Self::Ok(v),
            Err(e) => Self::Err(intern_err(e)),
        }
    }

    #[inline(always)]
    fn to_fact(&self) -> Fact<T>
    where
        T: Clone,
    {
        match self {
            Self::Ok(v) => Ok(v.clone()),
            Self::Err(id) => Err(resolve_err(*id)),
        }
    }
}

type FactArray<T> = [Option<StoredFact<T>>; PAGE_SLOTS];

struct SlotPage<T> {
    facts: FactArray<T>,
    // Shadow descriptor bytes are kept only when `!trust_bytes` (`Profile::Strict`,
    // `Profile::DebugFaults`, native replay, and unit tests). Under `Profile::Compat`
    // (`trust_bytes == true`), all writes go through managed D3D bridge APIs, so
    // omitting shadow bytes halves per-slot copy traffic (24 B vs 48 B).
    bytes: Option<Box<[Entry; PAGE_SLOTS]>>,
}

#[repr(align(128))]
struct AlignedAtomicUsize(AtomicUsize);

struct Page<T> {
    mask: AtomicU64,
    lock: AtomicU32,
    slots: UnsafeCell<Option<Box<SlotPage<T>>>>,
}

// SAFETY: `slots` is mutated or read exclusively while holding `lock` (or via `&mut Page`).
unsafe impl<T: Send> Sync for Page<T> {}

impl<T> Page<T> {
    #[inline(always)]
    fn new() -> Self {
        Self {
            mask: AtomicU64::new(0),
            lock: AtomicU32::new(0),
            slots: UnsafeCell::new(None),
        }
    }

    #[inline(always)]
    fn lock(&self) -> PageGuard<'_, T> {
        if self
            .lock
            .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            self.lock_slow();
        }
        PageGuard { page: self }
    }

    #[cold]
    #[inline(never)]
    fn lock_slow(&self) {
        let mut spins = 0u32;
        loop {
            while self.lock.load(Ordering::Relaxed) != 0 {
                if spins < 32 {
                    core::hint::spin_loop();
                    spins += 1;
                } else {
                    std::thread::yield_now();
                }
            }
            if self
                .lock
                .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return;
            }
        }
    }
}

struct PageGuard<'a, T> {
    page: &'a Page<T>,
}

impl<T> Deref for PageGuard<'_, T> {
    type Target = Option<Box<SlotPage<T>>>;
    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        // SAFETY: This guard holds exclusive ownership of `page.lock`.
        unsafe { &*self.page.slots.get() }
    }
}

impl<T> DerefMut for PageGuard<'_, T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: This guard holds exclusive ownership of `page.lock`.
        unsafe { &mut *self.page.slots.get() }
    }
}

impl<T> Drop for PageGuard<'_, T> {
    #[inline(always)]
    fn drop(&mut self) {
        self.page.lock.store(0, Ordering::Release);
    }
}

#[repr(C)]
struct Range<T> {
    base: usize,
    count: usize,
    end: usize,
    pages: Box<[Page<T>]>,
    released: AtomicBool,
    // Transitions `false -> true` at most once per heap when the first slot is
    // tracked, letting `copy_cached` / `get` / `recorded` skip touching `pages`
    // for untracked (e.g. compat SRV/CBV-only) staging heaps without sharing the
    // mutable `non_empty` cache line.
    ever_non_empty: AtomicBool,
    shader_visible: bool,
    trust_bytes: bool,
    // Counts pages with `mask != 0` so steady-state updates within populated
    // pages avoid shared atomic RMWs across threads.
    non_empty: AlignedAtomicUsize,
}

enum LockedPair<'a, T> {
    Same(PageGuard<'a, T>),
    Diff(PageGuard<'a, T>, PageGuard<'a, T>),
}

#[inline(always)]
fn lock_pair<'a, T>(dst: &'a Page<T>, src: &'a Page<T>) -> LockedPair<'a, T> {
    if std::ptr::eq(dst, src) {
        return LockedPair::Same(dst.lock());
    }
    if (dst as *const Page<T> as usize) < (src as *const Page<T> as usize) {
        let gd = dst.lock();
        let gs = src.lock();
        LockedPair::Diff(gd, gs)
    } else {
        let gs = src.lock();
        let gd = dst.lock();
        LockedPair::Diff(gd, gs)
    }
}

#[cold]
#[inline(never)]
fn alloc_slots<T: Copy>(keep_bytes: bool) -> Box<SlotPage<T>> {
    let facts: FactArray<T> = vec![None; PAGE_SLOTS].try_into().ok().unwrap();
    let bytes = keep_bytes.then(|| {
        vec![[0u8; STRIDE]; PAGE_SLOTS]
            .into_boxed_slice()
            .try_into()
            .ok()
            .unwrap()
    });
    Box::new(SlotPage { facts, bytes })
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
fn commit_mask(
    mask: &AtomicU64,
    non_empty: &AtomicUsize,
    ever: &AtomicBool,
    old: u64,
    new: u64,
) {
    if old != new {
        if old == 0 {
            non_empty.fetch_add(1, Ordering::Release);
            if !ever.load(Ordering::Relaxed) {
                ever.store(true, Ordering::Release);
            }
            mask.store(new, Ordering::Release);
        } else if new == 0 {
            mask.store(0, Ordering::Release);
            non_empty.fetch_sub(1, Ordering::Release);
        } else {
            mask.store(new, Ordering::Release);
        }
    }
}

#[inline(always)]
fn write_slot_entry<T: Copy>(
    guard: &mut Option<Box<SlotPage<T>>>,
    off: usize,
    val: Option<(Fact<T>, Entry)>,
    keep_bytes: bool,
    mask: &mut u64,
) {
    let bit = 1u64 << off;
    match val {
        Some((fact, entry)) => {
            let page = match guard.as_deref_mut() {
                Some(p) => p,
                None => guard.insert(alloc_slots(keep_bytes)).as_mut(),
            };
            page.facts[off] = Some(StoredFact::from_fact(fact));
            if let Some(b) = page.bytes.as_deref_mut() {
                b[off] = entry;
            }
            *mask |= bit;
        }
        None => {
            if let Some(page) = guard.as_deref_mut() {
                page.facts[off] = None;
            }
            *mask &= !bit;
        }
    }
}

#[inline(always)]
fn set_slot<T: Copy>(
    mask: &AtomicU64,
    non_empty: &AtomicUsize,
    ever: &AtomicBool,
    guard: &mut Option<Box<SlotPage<T>>>,
    off: usize,
    val: Option<(Fact<T>, Entry)>,
    keep_bytes: bool,
) {
    let old = mask.load(Ordering::Relaxed);
    let mut new = old;
    write_slot_entry(guard, off, val, keep_bytes, &mut new);
    commit_mask(mask, non_empty, ever, old, new);
}

#[inline]
fn clear_mask<T: Copy>(
    mask: &AtomicU64,
    non_empty: &AtomicUsize,
    ever: &AtomicBool,
    guard: &mut Option<Box<SlotPage<T>>>,
    bits: u64,
) {
    let old = mask.load(Ordering::Relaxed);
    let mut rem = old & bits;
    if rem == 0 {
        return;
    }
    if let Some(page) = guard.as_deref_mut() {
        while rem != 0 {
            let k = rem.trailing_zeros() as usize;
            rem &= rem - 1;
            page.facts[k] = None;
        }
    }
    commit_mask(mask, non_empty, ever, old, old & !bits);
}

#[inline(always)]
fn entries_eq(a: &Entry, b: &Entry) -> bool {
    let ap = a.as_ptr() as *const u64;
    let bp = b.as_ptr() as *const u64;
    unsafe {
        ap.read_unaligned() == bp.read_unaligned()
            && ap.add(1).read_unaligned() == bp.add(1).read_unaligned()
            && ap.add(2).read_unaligned() == bp.add(2).read_unaligned()
    }
}

#[inline(always)]
unsafe fn entry_ptr_eq(a: *const Entry, b: *const Entry) -> bool {
    let ap = a as *const u64;
    let bp = b as *const u64;
    unsafe {
        ap.read_unaligned() == bp.read_unaligned()
            && ap.add(1).read_unaligned() == bp.add(1).read_unaligned()
            && ap.add(2).read_unaligned() == bp.add(2).read_unaligned()
    }
}

#[cold]
#[inline(never)]
fn write_mismatch_ptr<T: Copy>(d_page: &mut SlotPage<T>, di: usize, dst_ptr: *const Entry) {
    d_page.facts[di] = Some(StoredFact::Err(ERR_COPY_MISMATCH));
    if let Some(db) = d_page.bytes.as_deref_mut() {
        db[di] = unsafe { dst_ptr.read_unaligned() };
    }
}

#[inline(always)]
unsafe fn copy_present_verified<T: Copy>(
    d_page: &mut SlotPage<T>,
    di: usize,
    s_page: &SlotPage<T>,
    si: usize,
    dst_ptr: *const Entry,
) {
    let src_fact = unsafe { s_page.facts.as_ptr().add(si) };
    let dst_fact = unsafe { d_page.facts.as_mut_ptr().add(di) };
    if unsafe { (*src_fact).is_none() } {
        return;
    }
    let matched = match s_page.bytes.as_deref() {
        Some(sb) => unsafe { entry_ptr_eq(sb.as_ptr().add(si), dst_ptr) },
        None => true,
    };
    if matched {
        unsafe {
            std::ptr::copy_nonoverlapping(src_fact, dst_fact, 1);
            if let Some(db) = d_page.bytes.as_deref_mut() {
                std::ptr::copy_nonoverlapping(dst_ptr, db.as_mut_ptr().add(di), 1);
            }
        }
    } else {
        write_mismatch_ptr(d_page, di, dst_ptr);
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

#[inline(always)]
unsafe fn copy_disjoint_entries(dst: usize, src: usize, count: usize) {
    let s = src as *const Entry;
    let d = dst as *mut Entry;
    if count <= 8 {
        for i in 0..count {
            let bytes = unsafe { s.add(i).read_unaligned() };
            unsafe { d.add(i).write_unaligned(bytes) };
        }
    } else {
        unsafe { std::ptr::copy_nonoverlapping(s, d, count) };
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

#[inline(always)]
unsafe fn flush_pending_raw(
    dst: usize,
    src: usize,
    raw_start: usize,
    raw_len: &mut usize,
    disjoint: bool,
) {
    let len = *raw_len;
    if len != 0 {
        *raw_len = 0;
        let d = dst + raw_start * STRIDE;
        let s = src + raw_start * STRIDE;
        if disjoint {
            unsafe { copy_disjoint_entries(d, s, len) };
        } else {
            unsafe { copy_raw_entries(d, s, len) };
        }
    }
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
unsafe fn copy_disjoint_single_page<T: Copy>(
    dst: usize,
    src: usize,
    count: usize,
    dr: &Range<T>,
    d0: usize,
    sr: &Range<T>,
    s0: usize,
    s_hit: bool,
) -> bool {
    let doff = d0 % PAGE_SLOTS;
    let soff = s0 % PAGE_SLOTS;
    let d_bits = range_mask(doff, count);
    let s_bits = range_mask(soff, count);
    let d_page = &dr.pages[d0 / PAGE_SLOTS];
    if !s_hit {
        let mut gd = d_page.lock();
        unsafe { copy_disjoint_entries(dst, src, count) };
        clear_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, &mut gd, d_bits);
        return true;
    }
    let s_page = &sr.pages[s0 / PAGE_SLOTS];
    let (mut gd, gs) = if (d_page as *const Page<T> as usize) < (s_page as *const Page<T> as usize) {
        (d_page.lock(), s_page.lock())
    } else {
        let gs = s_page.lock();
        (d_page.lock(), gs)
    };
    let s_old = s_page.mask.load(Ordering::Relaxed);
    let d_old = d_page.mask.load(Ordering::Relaxed);
    let s_rem = s_old & s_bits;
    let d_rem = d_old & d_bits;
    if s_rem == 0 {
        unsafe { copy_disjoint_entries(dst, src, count) };
        if d_rem != 0 {
            clear_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, &mut gd, d_bits);
        }
        return true;
    }
    let sp = gs.as_deref().unwrap();
    if sp.bytes.is_some() || gd.as_deref().is_some_and(|dp| dp.bytes.is_some()) {
        return false;
    }
    unsafe { copy_disjoint_entries(dst, src, count) };
    let dp = match gd.as_deref_mut() {
        Some(p) => p,
        None => gd.insert(alloc_slots(false)).as_mut(),
    };
    let s_shifted = (s_rem >> soff) << doff;
    if (s_rem.count_ones() as usize) * 4 >= count {
        unsafe {
            std::ptr::copy_nonoverlapping(
                sp.facts.as_ptr().add(soff),
                dp.facts.as_mut_ptr().add(doff),
                count,
            );
        }
    } else {
        let mut d_clear = d_rem & !s_shifted;
        while d_clear != 0 {
            let di = d_clear.trailing_zeros() as usize;
            d_clear &= d_clear - 1;
            unsafe { *dp.facts.get_unchecked_mut(di) = None };
        }
        let mut s_iter = s_rem;
        while s_iter != 0 {
            let si = s_iter.trailing_zeros() as usize;
            s_iter &= s_iter - 1;
            let di = doff + (si - soff);
            unsafe {
                std::ptr::copy_nonoverlapping(
                    sp.facts.as_ptr().add(si),
                    dp.facts.as_mut_ptr().add(di),
                    1,
                );
            }
        }
    }
    let d_new = (d_old & !d_bits) | s_shifted;
    commit_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, d_old, d_new);
    true
}

#[derive(Clone, Copy)]
struct Span {
    base: usize,
    end: usize,
}

pub(super) struct Heaps<T> {
    // Packed 16-byte `[base, end)` index (8 spans per 128B cache line) kept in
    // 1:1 sorted order with `ranges` so lookups never chase `Arc<Range<T>>`
    // pointers during binary search or MRU probes.
    spans: Vec<Span>,
    ranges: Vec<Arc<Range<T>>>,
}

impl<T> Clone for Heaps<T> {
    fn clone(&self) -> Self {
        Self {
            spans: self.spans.clone(),
            ranges: self.ranges.clone(),
        }
    }
}

impl<T> Default for Heaps<T> {
    fn default() -> Self {
        Self {
            spans: Vec::new(),
            ranges: Vec::new(),
        }
    }
}

// Per-thread cache-line-isolated RCU reader slots shared across `SharedHeaps`
// instances (`0` = free, `2` = owned-idle, `3` = owned-active). Readers only
// touch their own cache line; `register_with` / `forget` run under `write_lock`
// and wait for active readers before freeing the replaced snapshot `Box`.
const MAX_READER_SLOTS: usize = 128;

#[repr(align(128))]
struct ReaderSlot(AtomicU64);

static READER_SLOTS: [ReaderSlot; MAX_READER_SLOTS] =
    [const { ReaderSlot(AtomicU64::new(0)) }; MAX_READER_SLOTS];

const SRC_MRU_LEN: usize = 8;

#[derive(Clone, Copy)]
pub(super) struct CopyHints {
    dst: u32,
    src: [u32; SRC_MRU_LEN],
}

impl CopyHints {
    pub(super) const fn new() -> Self {
        Self {
            dst: u32::MAX,
            src: [u32::MAX; SRC_MRU_LEN],
        }
    }
}

pub(super) struct ReaderHints {
    pub(super) res_copy: Cell<CopyHints>,
    pub(super) res_write: Cell<Option<usize>>,
    pub(super) smp_copy: Cell<CopyHints>,
}

impl ReaderHints {
    const fn new() -> Self {
        Self {
            res_copy: Cell::new(CopyHints::new()),
            res_write: Cell::new(None),
            smp_copy: Cell::new(CopyHints::new()),
        }
    }
}

const SLOT_UNINIT: u32 = u32::MAX;
const SLOT_EXITED: u32 = u32::MAX - 1;

struct ReaderTls {
    slot: Cell<u32>,
    depth: Cell<u32>,
    hints: ReaderHints,
}

impl ReaderTls {
    const fn new_const() -> Self {
        Self {
            slot: Cell::new(SLOT_UNINIT),
            depth: Cell::new(0),
            hints: ReaderHints::new(),
        }
    }

    #[inline(always)]
    fn slot_idx(&self) -> Option<usize> {
        let s = self.slot.get();
        if (s as usize) < MAX_READER_SLOTS {
            Some(s as usize)
        } else if s == SLOT_UNINIT {
            self.init_slot()
        } else {
            None
        }
    }

    #[cold]
    #[inline(never)]
    fn init_slot(&self) -> Option<usize> {
        let mut acquired = None;
        for (i, s) in READER_SLOTS.iter().enumerate() {
            if s.0
                .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                acquired = Some(i);
                break;
            }
        }
        let Some(idx) = acquired else {
            self.slot.set(SLOT_EXITED);
            return None;
        };
        let registered = READER_EXIT_GUARD
            .try_with(|g| g.0.set(idx as u32))
            .is_ok();
        if !registered {
            READER_SLOTS[idx].0.store(0, Ordering::Release);
            self.slot.set(SLOT_EXITED);
            return None;
        }
        self.slot.set(idx as u32);
        Some(idx)
    }

    #[inline(always)]
    fn enter(&self, idx: usize) {
        let d = self.depth.get();
        if d == 0 {
            // Paired with `snapshot.load(SeqCst)` and the writer's
            // `snapshot.swap(_, SeqCst)` + `slot.load(SeqCst)` (Dekker RCsc:
            // emits `stlr; ldar` on ARM64 without a full `dmb ish` fence).
            unsafe { READER_SLOTS.get_unchecked(idx) }
                .0
                .store(3, Ordering::SeqCst);
        }
        self.depth.set(d + 1);
    }

    #[inline(always)]
    fn exit(&self, idx: usize) {
        let d = self.depth.get() - 1;
        self.depth.set(d);
        if d == 0 {
            unsafe { READER_SLOTS.get_unchecked(idx) }
                .0
                .store(2, Ordering::Release);
        }
    }
}

struct ReaderExitGuard(Cell<u32>);

impl Drop for ReaderExitGuard {
    fn drop(&mut self) {
        READER_TLS.with(|tls| tls.slot.set(SLOT_EXITED));
        let idx = self.0.get() as usize;
        if idx < MAX_READER_SLOTS {
            READER_SLOTS[idx].0.store(0, Ordering::Release);
        }
    }
}

thread_local! {
    // `const`-initialized with no `Drop` impl so hot `CopyDescriptorsSimple` calls
    // avoid lazy-init flag checks, `try_with` result wrapping, and TLS destructor
    // ordering checks on macOS ARM64.
    static READER_TLS: ReaderTls = const { ReaderTls::new_const() };
    static READER_EXIT_GUARD: ReaderExitGuard = ReaderExitGuard(Cell::new(SLOT_UNINIT));
}

struct SlotExit<'a> {
    tls: &'a ReaderTls,
    idx: usize,
}

impl Drop for SlotExit<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.tls.exit(self.idx);
    }
}

fn synchronize_readers() {
    for slot in &READER_SLOTS {
        let mut spins = 0u32;
        while slot.0.load(Ordering::SeqCst) == 3 {
            if spins < 64 {
                core::hint::spin_loop();
                spins += 1;
            } else {
                std::thread::yield_now();
            }
        }
    }
}

#[repr(align(128))]
struct AlignedAtomicPtr<T>(AtomicPtr<T>);

/// Wait-free read-side snapshot wrapper around [`Heaps<T>`], keeping high-rate
/// `CopyDescriptors*` and `Create*View` calls completely off the global `LIVE`
/// registry lock and avoiding cross-core reader-count cache-line bouncing.
#[repr(align(128))]
pub(super) struct SharedHeaps<T> {
    snapshot: AlignedAtomicPtr<Heaps<T>>,
    write_lock: Mutex<()>,
}

// SAFETY: Readers observe immutable `Heaps<T>` snapshots whose `Range<T>` entries
// synchronize internal page mutations with per-page spinlocks; snapshot writers
// serialize on `write_lock` and wait via `synchronize_readers()` before freeing.
unsafe impl<T: Send> Sync for SharedHeaps<T> {}
unsafe impl<T: Send> Send for SharedHeaps<T> {}

pub(super) struct ReadGuard<'a, T> {
    ptr: *const Heaps<T>,
    slot: Option<usize>,
    _fallback: Option<MutexGuard<'a, ()>>,
    _marker: PhantomData<&'a Heaps<T>>,
}

impl<T> Deref for ReadGuard<'_, T> {
    type Target = Heaps<T>;
    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        // SAFETY: `self.ptr` is kept alive until `Drop` releases the reader slot
        // (or `_fallback` releases `write_lock`).
        unsafe { &*self.ptr }
    }
}

impl<T> Drop for ReadGuard<'_, T> {
    #[inline(always)]
    fn drop(&mut self) {
        if let Some(idx) = self.slot {
            READER_TLS.with(|tls| tls.exit(idx));
        }
    }
}

impl<T> SharedHeaps<T> {
    pub(super) const fn new() -> Self {
        Self {
            snapshot: AlignedAtomicPtr(AtomicPtr::new(std::ptr::null_mut())),
            write_lock: Mutex::new(()),
        }
    }

    #[inline(always)]
    pub(super) fn with_read_hints<R>(
        &self,
        f: impl FnOnce(&Heaps<T>, &ReaderHints) -> R,
    ) -> Option<R> {
        if self.snapshot.0.load(Ordering::Relaxed).is_null() {
            return None;
        }
        let mut f = Some(f);
        let fast = READER_TLS.with(|tls| {
            let idx = tls.slot_idx()?;
            tls.enter(idx);
            let _exit = SlotExit { tls, idx };
            let ptr = self.snapshot.0.load(Ordering::SeqCst);
            if ptr.is_null() {
                return Some(None);
            }
            // SAFETY: Reader slot `idx` pins the snapshot across `f`.
            let res = (f.take().unwrap())(unsafe { &*ptr }, &tls.hints);
            Some(Some(res))
        });
        match fast {
            Some(res) => res,
            None => self.with_read_hints_slow(f.unwrap()),
        }
    }

    #[cold]
    #[inline(never)]
    fn with_read_hints_slow<R>(&self, f: impl FnOnce(&Heaps<T>, &ReaderHints) -> R) -> Option<R> {
        let _guard = self.write_lock.lock().unwrap();
        let ptr = self.snapshot.0.load(Ordering::Acquire);
        if ptr.is_null() {
            return None;
        }
        let hints = ReaderHints::new();
        // SAFETY: `write_lock` prevents freeing or replacing `ptr`.
        Some(f(unsafe { &*ptr }, &hints))
    }

    #[inline(always)]
    pub(super) fn with_read<R>(&self, f: impl FnOnce(&Heaps<T>) -> R) -> Option<R> {
        self.with_read_hints(|h, _| f(h))
    }

    /// Direct non-closure copy entry for `CopyDescriptorsSimple`, avoiding
    /// `Option<FnOnce>` wrapping and stack-spilled capture structs inside
    /// `READER_TLS.try_with`.
    #[inline(always)]
    pub(super) unsafe fn copy_direct<const IS_RESOURCE: bool>(
        &self,
        dst: usize,
        src: usize,
        count: usize,
    ) -> Option<Option<bool>>
    where
        T: Copy,
    {
        if self.snapshot.0.load(Ordering::Relaxed).is_null() {
            return None;
        }
        let fast = READER_TLS.with(|tls| {
            let idx = tls.slot_idx()?;
            tls.enter(idx);
            let _exit = SlotExit { tls, idx };
            let ptr = self.snapshot.0.load(Ordering::SeqCst);
            if ptr.is_null() {
                return Some(None);
            }
            let hints = if IS_RESOURCE {
                &tls.hints.res_copy
            } else {
                &tls.hints.smp_copy
            };
            // SAFETY: Reader slot `idx` pins the snapshot across `copy_cached`.
            Some(Some(unsafe { (*ptr).copy_cached(dst, src, count, hints) }))
        });
        match fast {
            Some(res) => res,
            None => unsafe { self.copy_direct_slow(dst, src, count) },
        }
    }

    #[cold]
    #[inline(never)]
    unsafe fn copy_direct_slow(&self, dst: usize, src: usize, count: usize) -> Option<Option<bool>>
    where
        T: Copy,
    {
        let _guard = self.write_lock.lock().unwrap();
        let ptr = self.snapshot.0.load(Ordering::Acquire);
        if ptr.is_null() {
            return None;
        }
        let hints = Cell::new(CopyHints::new());
        // SAFETY: `write_lock` prevents freeing or replacing `ptr`.
        Some(unsafe { (*ptr).copy_cached(dst, src, count, &hints) })
    }

    #[inline]
    pub(super) fn read(&self) -> Option<ReadGuard<'_, T>> {
        if self.snapshot.0.load(Ordering::Relaxed).is_null() {
            return None;
        }
        if let Some(idx) = READER_TLS.with(|tls| {
            let idx = tls.slot_idx()?;
            tls.enter(idx);
            Some(idx)
        }) {
            let ptr = self.snapshot.0.load(Ordering::SeqCst);
            if !ptr.is_null() {
                return Some(ReadGuard {
                    ptr,
                    slot: Some(idx),
                    _fallback: None,
                    _marker: PhantomData,
                });
            }
            READER_TLS.with(|tls| tls.exit(idx));
            return None;
        }
        let guard = self.write_lock.lock().unwrap();
        let ptr = self.snapshot.0.load(Ordering::Acquire);
        if ptr.is_null() {
            return None;
        }
        Some(ReadGuard {
            ptr,
            slot: None,
            _fallback: Some(guard),
            _marker: PhantomData,
        })
    }

    pub(super) fn register_with(
        &self,
        base: usize,
        count: usize,
        shader_visible: bool,
        trust_bytes: bool,
    ) {
        let _guard = self.write_lock.lock().unwrap();
        let cur = self.snapshot.0.load(Ordering::Acquire);
        // SAFETY: `write_lock` prevents concurrent frees of `cur`.
        let mut next = if cur.is_null() {
            Heaps::default()
        } else {
            unsafe { (*cur).clone() }
        };
        next.register_with(base, count, shader_visible, trust_bytes);
        let new_ptr = Box::into_raw(Box::new(next));
        let old = self.snapshot.0.swap(new_ptr, Ordering::SeqCst);
        if !old.is_null() {
            synchronize_readers();
            // SAFETY: No reader can still hold a pointer to `old`.
            unsafe { drop(Box::from_raw(old)) };
        }
    }

    pub(super) fn release(&self, base: usize) {
        let _guard = self.write_lock.lock().unwrap();
        let cur = self.snapshot.0.load(Ordering::Acquire);
        if !cur.is_null() {
            // SAFETY: `write_lock` prevents concurrent frees of `cur`.
            unsafe { &*cur }.release(base);
        }
    }

    pub(super) fn forget(&self, base: usize) {
        let _guard = self.write_lock.lock().unwrap();
        let cur = self.snapshot.0.load(Ordering::Acquire);
        if cur.is_null() {
            return;
        }
        // SAFETY: `write_lock` prevents concurrent frees of `cur`.
        let cur_ref = unsafe { &*cur };
        if cur_ref.spans.binary_search_by_key(&base, |s| s.base).is_err() {
            return;
        }
        let mut next = cur_ref.clone();
        next.forget(base);
        let new_ptr = if next.ranges.is_empty() {
            std::ptr::null_mut()
        } else {
            Box::into_raw(Box::new(next))
        };
        let old = self.snapshot.0.swap(new_ptr, Ordering::SeqCst);
        synchronize_readers();
        // SAFETY: No reader can still hold a pointer to `old`.
        unsafe { drop(Box::from_raw(old)) };
    }
}

impl<T> Heaps<T> {
    #[cfg(test)]
    pub(super) fn register(&mut self, base: usize, count: usize) {
        self.register_with(base, count, false, false);
    }

    pub(super) fn register_with(
        &mut self,
        base: usize,
        count: usize,
        shader_visible: bool,
        trust_bytes: bool,
    ) {
        let end = base + count * STRIDE;
        let num_pages = count.div_ceil(PAGE_SLOTS);
        let pages: Box<[Page<T>]> = (0..num_pages).map(|_| Page::new()).collect();
        let range = Arc::new(Range {
            base,
            count,
            end,
            pages,
            released: AtomicBool::new(false),
            ever_non_empty: AtomicBool::new(false),
            shader_visible,
            trust_bytes,
            non_empty: AlignedAtomicUsize(AtomicUsize::new(0)),
        });
        let span = Span { base, end };
        match self.spans.binary_search_by_key(&base, |s| s.base) {
            Ok(i) => {
                self.spans[i] = span;
                self.ranges[i] = range;
            }
            Err(i) => {
                self.spans.insert(i, span);
                self.ranges.insert(i, range);
            }
        }
    }

    #[inline(always)]
    fn find_range(&self, addr: usize) -> Option<(&Range<T>, usize)> {
        debug_assert_eq!(self.spans.len(), self.ranges.len());
        let i = self.spans.partition_point(|s| s.base <= addr);
        let idx = i.checked_sub(1)?;
        let s = unsafe { *self.spans.get_unchecked(idx) };
        let delta = addr - s.base;
        (addr < s.end && delta.is_multiple_of(STRIDE)).then(|| {
            (
                unsafe { self.ranges.get_unchecked(idx).as_ref() },
                delta / STRIDE,
            )
        })
    }

    #[inline(always)]
    fn find_range_hint(&self, addr: usize, hint: &mut Option<usize>) -> Option<(&Range<T>, usize)> {
        debug_assert_eq!(self.spans.len(), self.ranges.len());
        if let Some(i) = *hint {
            if let Some(&s) = self.spans.get(i) {
                if addr >= s.base && addr < s.end {
                    let delta = addr - s.base;
                    return delta.is_multiple_of(STRIDE).then(|| {
                        (
                            unsafe { self.ranges.get_unchecked(i).as_ref() },
                            delta / STRIDE,
                        )
                    });
                }
            }
        }
        let i = self.spans.partition_point(|s| s.base <= addr);
        let idx = i.checked_sub(1)?;
        let s = unsafe { *self.spans.get_unchecked(idx) };
        if addr < s.end {
            *hint = Some(idx);
            let delta = addr - s.base;
            delta.is_multiple_of(STRIDE).then(|| {
                (
                    unsafe { self.ranges.get_unchecked(idx).as_ref() },
                    delta / STRIDE,
                )
            })
        } else {
            None
        }
    }

    #[cold]
    #[inline(never)]
    fn find_range_miss(&self, addr: usize) -> Option<(usize, &Range<T>, usize)> {
        let i = self.spans.partition_point(|s| s.base <= addr);
        let idx = i.checked_sub(1)?;
        let s = unsafe { *self.spans.get_unchecked(idx) };
        if addr < s.end {
            let delta = addr - s.base;
            delta.is_multiple_of(STRIDE).then(|| {
                (
                    idx,
                    unsafe { self.ranges.get_unchecked(idx).as_ref() },
                    delta / STRIDE,
                )
            })
        } else {
            None
        }
    }

    #[inline(always)]
    fn find_range_u32(&self, addr: usize, hint: &mut u32, dirty: &mut bool) -> Option<(&Range<T>, usize)> {
        debug_assert_eq!(self.spans.len(), self.ranges.len());
        let hi = *hint as usize;
        if let Some(&s) = self.spans.get(hi) {
            if addr >= s.base && addr < s.end {
                let delta = addr - s.base;
                return delta.is_multiple_of(STRIDE).then(|| {
                    (
                        unsafe { self.ranges.get_unchecked(hi).as_ref() },
                        delta / STRIDE,
                    )
                });
            }
        }
        let (idx, r, slot) = self.find_range_miss(addr)?;
        if idx < u32::MAX as usize {
            *hint = idx as u32;
            *dirty = true;
        }
        Some((r, slot))
    }

    #[inline(always)]
    fn find_range_mru(
        &self,
        addr: usize,
        mru: &mut [u32; SRC_MRU_LEN],
        dirty: &mut bool,
    ) -> Option<(&Range<T>, usize)> {
        debug_assert_eq!(self.spans.len(), self.ranges.len());
        for k in 0..SRC_MRU_LEN {
            let idx = mru[k] as usize;
            if let Some(&s) = self.spans.get(idx) {
                if addr >= s.base && addr < s.end {
                    if k != 0 {
                        mru[..=k].rotate_right(1);
                        *dirty = true;
                    }
                    let delta = addr - s.base;
                    return delta.is_multiple_of(STRIDE).then(|| {
                        (
                            unsafe { self.ranges.get_unchecked(idx).as_ref() },
                            delta / STRIDE,
                        )
                    });
                }
            } else if mru[k] == u32::MAX {
                break;
            }
        }
        let (idx, r, slot) = self.find_range_miss(addr)?;
        if idx < u32::MAX as usize {
            mru.rotate_right(1);
            mru[0] = idx as u32;
            *dirty = true;
        }
        Some((r, slot))
    }

    #[inline]
    fn overlaps_any(&self, start: usize, end: usize) -> bool {
        let i = self.spans.partition_point(|s| s.end <= start);
        self.spans.get(i).is_some_and(|s| s.base < end)
    }

    #[inline]
    pub(super) fn contains(&self, addr: usize) -> bool {
        self.find_range(addr).is_some()
    }

    // Deferred destruction can keep even a CPU staging allocation mapped.
    // Copies made earlier own their records. A later copy from this storage
    // cannot use either the old record or the raw encoding fallback.
    pub(super) fn release(&self, base: usize) {
        if let Ok(i) = self.spans.binary_search_by_key(&base, |s| s.base) {
            let range = &self.ranges[i];
            range.released.store(true, Ordering::Release);
            for page in range.pages.iter() {
                if page.mask.load(Ordering::Acquire) == 0 {
                    continue;
                }
                let mut guard = page.lock();
                let old = page.mask.load(Ordering::Relaxed);
                if old != 0 {
                    *guard = None;
                    commit_mask(&page.mask, &range.non_empty.0, &range.ever_non_empty, old, 0);
                }
            }
        }
    }

    pub(super) fn forget(&mut self, base: usize) {
        if let Ok(i) = self.spans.binary_search_by_key(&base, |s| s.base) {
            self.spans.remove(i);
            self.ranges.remove(i);
        }
    }

    pub(super) fn invalidate(&self, addr: usize, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let start = addr.saturating_sub(STRIDE - 1);
        let end = addr.saturating_add(bytes);
        let first_range = self.spans.partition_point(|s| s.end <= start);
        for (s, r) in self.spans[first_range..].iter().zip(&self.ranges[first_range..]) {
            if s.base >= end {
                break;
            }
            if !r.ever_non_empty.load(Ordering::Acquire)
                || r.non_empty.0.load(Ordering::Acquire) == 0
            {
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
                let mut guard = page.lock();
                let old = page.mask.load(Ordering::Relaxed);
                let mut rem = old & bits;
                if rem != 0 {
                    if let Some(sp) = guard.as_deref_mut() {
                        while rem != 0 {
                            let k = rem.trailing_zeros() as usize;
                            rem &= rem - 1;
                            sp.facts[k] = None;
                        }
                    }
                    commit_mask(&page.mask, &r.non_empty.0, &r.ever_non_empty, old, old & !bits);
                }
            }
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.ranges.iter().all(|r| {
            r.non_empty.0.load(Ordering::Acquire) == 0
                && r.pages.iter().all(|p| p.mask.load(Ordering::Acquire) == 0)
        })
    }
}

impl<T: Copy> Heaps<T> {
    // Caller has checked contains() before constructing the fact.
    #[cfg(test)]
    pub(super) fn put(&self, dst: usize, bytes: Entry, fact: Fact<T>) {
        let (r, idx) = self.find_range(dst).expect("slot outside registered heap");
        let page = &r.pages[idx / PAGE_SLOTS];
        let mut guard = page.lock();
        set_slot(
            &page.mask,
            &r.non_empty.0,
            &r.ever_non_empty,
            &mut guard,
            idx % PAGE_SLOTS,
            Some((fact, bytes)),
            !r.trust_bytes,
        );
    }

    /// Write `bytes` to `dst` and record its provenance atomically under the
    /// destination page lock when `dst` falls in a registered heap.
    /// Returns `Some(shader_visible)` when `dst` lies in a registered heap, or
    /// `None` when `dst` is outside all tracked heaps.
    ///
    /// # Safety
    /// `dst` must be valid for an exclusive unaligned `Entry` write.
    #[inline]
    pub(super) unsafe fn write_and_put(
        &self,
        dst: usize,
        bytes: Entry,
        make: impl FnOnce() -> Fact<T>,
    ) -> Option<bool> {
        if let Some((r, idx)) = self.find_range(dst) {
            let page = &r.pages[idx / PAGE_SLOTS];
            let mut guard = page.lock();
            unsafe { (dst as *mut Entry).write_unaligned(bytes) };
            let fact = make();
            set_slot(
                &page.mask,
                &r.non_empty.0,
                &r.ever_non_empty,
                &mut guard,
                idx % PAGE_SLOTS,
                Some((fact, bytes)),
                !r.trust_bytes,
            );
            Some(r.shader_visible)
        } else {
            unsafe { (dst as *mut Entry).write_unaligned(bytes) };
            None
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
    ) -> Option<bool> {
        let mut h = hint.get();
        let hit = self.find_range_hint(dst, &mut h);
        hint.set(h);
        if let Some((r, idx)) = hit {
            if r.ever_non_empty.load(Ordering::Acquire) {
                let page = &r.pages[idx / PAGE_SLOTS];
                let bit = 1u64 << (idx % PAGE_SLOTS);
                if (page.mask.load(Ordering::Acquire) & bit) != 0 {
                    let mut guard = page.lock();
                    unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                    clear_mask(&page.mask, &r.non_empty.0, &r.ever_non_empty, &mut guard, bit);
                    return Some(r.shader_visible);
                }
            }
            unsafe { (dst as *mut Entry).write_unaligned(bytes) };
            Some(r.shader_visible)
        } else {
            unsafe { (dst as *mut Entry).write_unaligned(bytes) };
            None
        }
    }

    // Move in memmove order. Check the actual source while it is still
    // readable, so a damaged copy can never recover its old provenance.
    #[cfg(test)]
    pub(super) unsafe fn copy(&self, dst: usize, src: usize, count: usize) -> Option<bool> {
        let hints = Cell::new(CopyHints::new());
        unsafe { self.copy_cached(dst, src, count, &hints) }
    }

    /// Same contract as [`copy`], reusing caller-owned `(dst, src)` range index
    /// hints across a batch held under a single snapshot guard.
    /// Returns `Some(shader_visible)` when `dst..dst+count` lies inside a single
    /// registered range, or `None` otherwise.
    #[inline(always)]
    pub(super) unsafe fn copy_cached(
        &self,
        dst: usize,
        src: usize,
        count: usize,
        hints: &Cell<CopyHints>,
    ) -> Option<bool> {
        if count == 0 || dst == src {
            return Some(false);
        }
        let Some(span) = count.checked_mul(STRIDE) else {
            return None;
        };
        let mut h = hints.get();
        let mut dirty = false;
        let dst_hit = self
            .find_range_u32(dst, &mut h.dst, &mut dirty)
            .filter(|(r, _)| dst.checked_add(span).is_some_and(|e| e <= r.end));
        let Some((dr, d0)) = dst_hit else {
            if dirty {
                hints.set(h);
            }
            return unsafe { self.copy_unmanaged_dst(dst, src, count, span) };
        };
        let visible = Some(dr.shader_visible);
        let src_hit = self
            .find_range_mru(src, &mut h.src, &mut dirty)
            .filter(|(r, _)| src.checked_add(span).is_some_and(|e| e <= r.end));
        if dirty {
            hints.set(h);
        }
        if let Some((sr, s0)) = src_hit {
            if !sr.released.load(Ordering::Acquire) {
                let d_ever = dr.ever_non_empty.load(Ordering::Acquire);
                let s_ever = sr.ever_non_empty.load(Ordering::Acquire);
                let disjoint = !std::ptr::eq(dr, sr);
                if !d_ever && !s_ever {
                    if disjoint {
                        unsafe { copy_disjoint_entries(dst, src, count) };
                    } else {
                        unsafe { copy_raw_entries(dst, src, count) };
                    }
                    return visible;
                }
                let doff = d0 % PAGE_SLOTS;
                let soff = s0 % PAGE_SLOTS;
                if doff + count <= PAGE_SLOTS && soff + count <= PAGE_SLOTS {
                    let dp_idx = d0 / PAGE_SLOTS;
                    let sp_idx = s0 / PAGE_SLOTS;
                    let d_bits = range_mask(doff, count);
                    let s_bits = range_mask(soff, count);
                    let d_hit = d_ever
                        && (dr.pages[dp_idx].mask.load(Ordering::Acquire) & d_bits) != 0;
                    let s_hit = s_ever
                        && (sr.pages[sp_idx].mask.load(Ordering::Acquire) & s_bits) != 0;
                    let disjoint_pages = disjoint || dp_idx != sp_idx;
                    if !d_hit && !s_hit {
                        if disjoint_pages {
                            unsafe { copy_disjoint_entries(dst, src, count) };
                        } else {
                            unsafe { copy_raw_entries(dst, src, count) };
                        }
                        return visible;
                    }
                    if disjoint_pages
                        && dr.trust_bytes
                        && unsafe {
                            copy_disjoint_single_page(dst, src, count, dr, d0, sr, s0, s_hit)
                        }
                    {
                        return visible;
                    }
                }
            }
        }
        unsafe { self.copy_cached_slow(dst, src, count, span, dr, d0, src_hit) };
        visible
    }

    #[inline(never)]
    unsafe fn copy_unmanaged_dst(
        &self,
        dst: usize,
        src: usize,
        count: usize,
        span: usize,
    ) -> Option<bool> {
        let dst_end = dst.saturating_add(span);
        if !self.overlaps_any(dst, dst_end) {
            unsafe { copy_raw_entries(dst, src, count) };
        } else {
            unsafe { self.copy_per_slot(dst, src, count) };
        }
        None
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    unsafe fn copy_cached_slow(
        &self,
        dst: usize,
        src: usize,
        count: usize,
        span: usize,
        dr: &Range<T>,
        d0: usize,
        src_hit: Option<(&Range<T>, usize)>,
    ) {
        let src_end = src.saturating_add(span);
        let forward = dst <= src;
        let keep_bytes = !dr.trust_bytes;
        match src_hit {
            Some((sr, s0)) if !sr.released.load(Ordering::Acquire) => {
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
                        let mut gd = d_page.lock();
                        let bytes = unsafe { (src as *const Entry).read_unaligned() };
                        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                        clear_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, &mut gd, d_bit);
                        return;
                    }
                    match lock_pair(d_page, s_page) {
                        LockedPair::Same(mut g) => {
                            let bytes = unsafe { (src as *const Entry).read_unaligned() };
                            unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                            let old = d_page.mask.load(Ordering::Relaxed);
                            let mut new = old;
                            if let Some(sp) = g.as_deref_mut() {
                                if let Some(fact) = sp.facts[soff] {
                                    let ok = sp
                                        .bytes
                                        .as_deref()
                                        .is_none_or(|b| entries_eq(&b[soff], &bytes));
                                    sp.facts[doff] = Some(if ok {
                                        fact
                                    } else {
                                        StoredFact::Err(ERR_COPY_MISMATCH)
                                    });
                                    if let Some(b) = sp.bytes.as_deref_mut() {
                                        b[doff] = bytes;
                                    }
                                    new |= d_bit;
                                } else {
                                    sp.facts[doff] = None;
                                    new &= !d_bit;
                                }
                            } else {
                                new &= !d_bit;
                            }
                            commit_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, old, new);
                        }
                        LockedPair::Diff(mut gd, gs) => {
                            let bytes = unsafe { (src as *const Entry).read_unaligned() };
                            unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                            let s_old = s_page.mask.load(Ordering::Relaxed);
                            let d_old = d_page.mask.load(Ordering::Relaxed);
                            if (s_old & s_bit) != 0 {
                                let sp = gs.as_deref().unwrap();
                                let dp = match gd.as_deref_mut() {
                                    Some(p) => p,
                                    None => gd.insert(alloc_slots(keep_bytes)).as_mut(),
                                };
                                if dr.trust_bytes && sp.bytes.is_none() && dp.bytes.is_none() {
                                    unsafe {
                                        std::ptr::copy_nonoverlapping(
                                            sp.facts.as_ptr().add(soff),
                                            dp.facts.as_mut_ptr().add(doff),
                                            1,
                                        );
                                    }
                                } else {
                                    unsafe {
                                        copy_present_verified(dp, doff, sp, soff, &bytes);
                                    }
                                }
                                commit_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, d_old, d_old | d_bit);
                            } else if (d_old & d_bit) != 0 {
                                if let Some(dp) = gd.as_deref_mut() {
                                    dp.facts[doff] = None;
                                }
                                commit_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, d_old, d_old & !d_bit);
                            }
                        }
                    }
                    return;
                }
                if (!dr.ever_non_empty.load(Ordering::Acquire)
                    || dr.non_empty.0.load(Ordering::Acquire) == 0)
                    && (!sr.ever_non_empty.load(Ordering::Acquire)
                        || sr.non_empty.0.load(Ordering::Acquire) == 0)
                {
                    unsafe { copy_raw_entries(dst, src, count) };
                    return;
                }
                let disjoint_ranges = !std::ptr::eq(dr, sr);
                let mut raw_start = 0usize;
                let mut raw_len = 0usize;
                let mut cursor = if forward { 0 } else { count };
                while if forward { cursor < count } else { cursor > 0 } {
                    let (start, chunk, next) = next_run(cursor, count, d0, s0, forward);
                    cursor = next;
                    let dp_idx = (d0 + start) / PAGE_SLOTS;
                    let doff = (d0 + start) % PAGE_SLOTS;
                    let sp_idx = (s0 + start) / PAGE_SLOTS;
                    let soff = (s0 + start) % PAGE_SLOTS;
                    let d_page = &dr.pages[dp_idx];
                    let s_page = &sr.pages[sp_idx];
                    let d_bits = range_mask(doff, chunk);
                    let s_bits = range_mask(soff, chunk);
                    let d_hit = (d_page.mask.load(Ordering::Acquire) & d_bits) != 0;
                    let s_hit = (s_page.mask.load(Ordering::Acquire) & s_bits) != 0;
                    if !d_hit && !s_hit {
                        if raw_len == 0 || !forward {
                            raw_start = start;
                        }
                        raw_len += chunk;
                        continue;
                    }
                    unsafe {
                        flush_pending_raw(dst, src, raw_start, &mut raw_len, disjoint_ranges);
                    }
                    if !s_hit && !std::ptr::eq(d_page, s_page) {
                        let mut gd = d_page.lock();
                        unsafe {
                            if disjoint_ranges {
                                copy_disjoint_entries(dst + start * STRIDE, src + start * STRIDE, chunk);
                            } else {
                                copy_raw_entries(dst + start * STRIDE, src + start * STRIDE, chunk);
                            }
                        }
                        clear_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, &mut gd, d_bits);
                        continue;
                    }
                    match lock_pair(d_page, s_page) {
                        LockedPair::Same(mut g) => {
                            let old = d_page.mask.load(Ordering::Relaxed);
                            let Some(sp) = g.as_deref_mut().filter(|_| (old & (d_bits | s_bits)) != 0)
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
                                let bit = 1u64 << (doff + k);
                                if let Some(fact) = sp.facts[soff + k] {
                                    let ok = sp
                                        .bytes
                                        .as_deref()
                                        .is_none_or(|b| entries_eq(&b[soff + k], &bytes));
                                    sp.facts[doff + k] = Some(if ok {
                                        fact
                                    } else {
                                        StoredFact::Err(ERR_COPY_MISMATCH)
                                    });
                                    if let Some(b) = sp.bytes.as_deref_mut() {
                                        b[doff + k] = bytes;
                                    }
                                    new |= bit;
                                } else {
                                    sp.facts[doff + k] = None;
                                    new &= !bit;
                                }
                            }
                            commit_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, old, new);
                        }
                        LockedPair::Diff(mut gd, gs) => {
                            let s_old = s_page.mask.load(Ordering::Relaxed);
                            let d_old = d_page.mask.load(Ordering::Relaxed);
                            let s_rem = s_old & s_bits;
                            let d_rem = d_old & d_bits;
                            if s_rem == 0 && d_rem == 0 {
                                unsafe {
                                    if disjoint_ranges {
                                        copy_disjoint_entries(
                                            dst + start * STRIDE,
                                            src + start * STRIDE,
                                            chunk,
                                        );
                                    } else {
                                        copy_raw_entries(
                                            dst + start * STRIDE,
                                            src + start * STRIDE,
                                            chunk,
                                        );
                                    }
                                }
                                continue;
                            }
                            if s_rem == 0 {
                                unsafe {
                                    if disjoint_ranges {
                                        copy_disjoint_entries(
                                            dst + start * STRIDE,
                                            src + start * STRIDE,
                                            chunk,
                                        );
                                    } else {
                                        copy_raw_entries(
                                            dst + start * STRIDE,
                                            src + start * STRIDE,
                                            chunk,
                                        );
                                    }
                                }
                                clear_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, &mut gd, d_bits);
                                continue;
                            }
                            let d_base = dst + start * STRIDE;
                            let s_base = src + start * STRIDE;
                            unsafe { copy_disjoint_entries(d_base, s_base, chunk) };
                            let s_shifted = (s_rem >> soff) << doff;
                            let dp = match gd.as_deref_mut() {
                                Some(p) => p,
                                None => gd.insert(alloc_slots(keep_bytes)).as_mut(),
                            };
                            let sp = gs.as_deref().unwrap();
                            if dr.trust_bytes && sp.bytes.is_none() && dp.bytes.is_none() {
                                // Both `Some` and `None` slots are copied verbatim; use a single
                                // vectorized memcpy for dense runs and a bit-scan for sparse runs.
                                if (s_rem.count_ones() as usize) * 4 >= chunk {
                                    unsafe {
                                        std::ptr::copy_nonoverlapping(
                                            sp.facts.as_ptr().add(soff),
                                            dp.facts.as_mut_ptr().add(doff),
                                            chunk,
                                        );
                                    }
                                } else {
                                    let mut d_clear = d_rem & !s_shifted;
                                    while d_clear != 0 {
                                        let di = d_clear.trailing_zeros() as usize;
                                        d_clear &= d_clear - 1;
                                        unsafe { *dp.facts.get_unchecked_mut(di) = None };
                                    }
                                    let mut s_iter = s_rem;
                                    while s_iter != 0 {
                                        let si = s_iter.trailing_zeros() as usize;
                                        s_iter &= s_iter - 1;
                                        let di = doff + (si - soff);
                                        unsafe {
                                            std::ptr::copy_nonoverlapping(
                                                sp.facts.as_ptr().add(si),
                                                dp.facts.as_mut_ptr().add(di),
                                                1,
                                            );
                                        }
                                    }
                                }
                            } else {
                                let mut d_clear = d_rem & !s_shifted;
                                while d_clear != 0 {
                                    let di = d_clear.trailing_zeros() as usize;
                                    d_clear &= d_clear - 1;
                                    unsafe { *dp.facts.get_unchecked_mut(di) = None };
                                }
                                let mut s_iter = s_rem;
                                while s_iter != 0 {
                                    let si = s_iter.trailing_zeros() as usize;
                                    s_iter &= s_iter - 1;
                                    let k = si - soff;
                                    let di = doff + k;
                                    unsafe {
                                        copy_present_verified(
                                            dp,
                                            di,
                                            sp,
                                            si,
                                            (d_base + k * STRIDE) as *const Entry,
                                        );
                                    }
                                }
                            }
                            let d_new = (d_old & !d_bits) | s_shifted;
                            commit_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, d_old, d_new);
                        }
                    }
                }
                unsafe {
                    flush_pending_raw(dst, src, raw_start, &mut raw_len, disjoint_ranges);
                }
            }
            Some(_) => {
                // Source lies inside a single released heap.
                let mut cursor = if forward { 0 } else { count };
                while if forward { cursor < count } else { cursor > 0 } {
                    let (start, chunk, next) = next_dst_run(cursor, count, d0, forward);
                    cursor = next;
                    let dp_idx = (d0 + start) / PAGE_SLOTS;
                    let doff = (d0 + start) % PAGE_SLOTS;
                    let d_page = &dr.pages[dp_idx];
                    let mut gd = d_page.lock();
                    let dp = match gd.as_deref_mut() {
                        Some(p) => p,
                        None => gd.insert(alloc_slots(keep_bytes)).as_mut(),
                    };
                    let d_old = d_page.mask.load(Ordering::Relaxed);
                    for step in 0..chunk {
                        let k = if forward { step } else { chunk - 1 - step };
                        let i = start + k;
                        let from = src + i * STRIDE;
                        let to = dst + i * STRIDE;
                        let bytes = unsafe { (from as *const Entry).read_unaligned() };
                        unsafe { (to as *mut Entry).write_unaligned(bytes) };
                        dp.facts[doff + k] = Some(StoredFact::Err(ERR_RELEASED_SRC));
                        if let Some(db) = dp.bytes.as_deref_mut() {
                            db[doff + k] = bytes;
                        }
                    }
                    commit_mask(
                        &d_page.mask,
                        &dr.non_empty.0,
                        &dr.ever_non_empty,
                        d_old,
                        d_old | range_mask(doff, chunk),
                    );
                }
            }
            None if !self.overlaps_any(src, src_end) => {
                if !dr.ever_non_empty.load(Ordering::Acquire)
                    || dr.non_empty.0.load(Ordering::Acquire) == 0
                {
                    unsafe { copy_raw_entries(dst, src, count) };
                    return;
                }
                let mut raw_start = 0usize;
                let mut raw_len = 0usize;
                let mut cursor = if forward { 0 } else { count };
                while if forward { cursor < count } else { cursor > 0 } {
                    let (start, chunk, next) = next_dst_run(cursor, count, d0, forward);
                    cursor = next;
                    let dp_idx = (d0 + start) / PAGE_SLOTS;
                    let doff = (d0 + start) % PAGE_SLOTS;
                    let d_page = &dr.pages[dp_idx];
                    let d_bits = range_mask(doff, chunk);
                    if (d_page.mask.load(Ordering::Acquire) & d_bits) == 0 {
                        if raw_len == 0 || !forward {
                            raw_start = start;
                        }
                        raw_len += chunk;
                        continue;
                    }
                    unsafe { flush_pending_raw(dst, src, raw_start, &mut raw_len, false) };
                    let mut gd = d_page.lock();
                    unsafe {
                        copy_raw_entries(dst + start * STRIDE, src + start * STRIDE, chunk);
                    }
                    clear_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, &mut gd, d_bits);
                }
                unsafe { flush_pending_raw(dst, src, raw_start, &mut raw_len, false) };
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
            let keep_bytes = !dr.trust_bytes;
            match self.find_range(from) {
                Some((sr, si)) if !sr.released.load(Ordering::Acquire) => {
                    let s_page = &sr.pages[si / PAGE_SLOTS];
                    let soff = si % PAGE_SLOTS;
                    match lock_pair(d_page, s_page) {
                        LockedPair::Same(mut g) => {
                            let bytes = unsafe { (from as *const Entry).read_unaligned() };
                            unsafe { (to as *mut Entry).write_unaligned(bytes) };
                            let old = d_page.mask.load(Ordering::Relaxed);
                            let mut new = old;
                            if let Some(sp) = g.as_deref_mut() {
                                let bit = 1u64 << doff;
                                if let Some(fact) = sp.facts[soff] {
                                    let ok = sp
                                        .bytes
                                        .as_deref()
                                        .is_none_or(|b| entries_eq(&b[soff], &bytes));
                                    sp.facts[doff] = Some(if ok {
                                        fact
                                    } else {
                                        StoredFact::Err(ERR_COPY_MISMATCH)
                                    });
                                    if let Some(b) = sp.bytes.as_deref_mut() {
                                        b[doff] = bytes;
                                    }
                                    new |= bit;
                                } else {
                                    sp.facts[doff] = None;
                                    new &= !bit;
                                }
                            }
                            commit_mask(&d_page.mask, &dr.non_empty.0, &dr.ever_non_empty, old, new);
                        }
                        LockedPair::Diff(mut gd, gs) => {
                            let bytes = unsafe { (from as *const Entry).read_unaligned() };
                            unsafe { (to as *mut Entry).write_unaligned(bytes) };
                            let val = gs.as_deref().and_then(|sp| {
                                let fact = sp.facts[soff]?;
                                let ok = sp
                                    .bytes
                                    .as_deref()
                                    .is_none_or(|b| entries_eq(&b[soff], &bytes));
                                Some((
                                    if ok {
                                        fact.to_fact()
                                    } else {
                                        Err(COPY_MISMATCH_ERR)
                                    },
                                    bytes,
                                ))
                            });
                            set_slot(
                                &d_page.mask,
                                &dr.non_empty.0,
                                &dr.ever_non_empty,
                                &mut gd,
                                doff,
                                val,
                                keep_bytes,
                            );
                        }
                    }
                }
                Some(_) => {
                    let mut gd = d_page.lock();
                    let bytes = unsafe { (from as *const Entry).read_unaligned() };
                    unsafe { (to as *mut Entry).write_unaligned(bytes) };
                    set_slot(
                        &d_page.mask,
                        &dr.non_empty.0,
                        &dr.ever_non_empty,
                        &mut gd,
                        doff,
                        Some((Err(RELEASED_SRC_ERR), bytes)),
                        keep_bytes,
                    );
                }
                None => {
                    let mut gd = d_page.lock();
                    let bytes = unsafe { (from as *const Entry).read_unaligned() };
                    unsafe { (to as *mut Entry).write_unaligned(bytes) };
                    set_slot(
                        &d_page.mask,
                        &dr.non_empty.0,
                        &dr.ever_non_empty,
                        &mut gd,
                        doff,
                        None,
                        keep_bytes,
                    );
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
        if !r.ever_non_empty.load(Ordering::Acquire) {
            return Ok(None);
        }
        let page = &r.pages[idx / PAGE_SLOTS];
        let off = idx % PAGE_SLOTS;
        if (page.mask.load(Ordering::Acquire) & (1u64 << off)) == 0 {
            return Ok(None);
        }
        let guard = page.lock();
        let Some(sp) = guard.as_deref() else {
            return Ok(None);
        };
        let Some(fact) = sp.facts[off].as_ref() else {
            return Ok(None);
        };
        if r.released.load(Ordering::Acquire) {
            return Err(RELEASED_OWNER_ERR);
        }
        let fact = fact.to_fact()?;
        let bytes = match sp.bytes.as_deref() {
            Some(b) => b[off],
            // SAFETY: `addr` lies inside a live, non-released registered heap held
            // under `LIVE.read()`, and `page.lock()` serializes managed writes.
            None => unsafe { (addr as *const Entry).read_unaligned() },
        };
        Ok(Some((fact, bytes)))
    }

    pub(super) fn get(&self, addr: usize, bytes: Entry) -> Result<Option<T>, &'static str> {
        let Some((r, idx)) = self.find_range(addr) else {
            return Ok(None);
        };
        if !r.ever_non_empty.load(Ordering::Acquire) {
            return Ok(None);
        }
        let page = &r.pages[idx / PAGE_SLOTS];
        let off = idx % PAGE_SLOTS;
        if (page.mask.load(Ordering::Acquire) & (1u64 << off)) == 0 {
            return Ok(None);
        }
        let guard = page.lock();
        let Some(sp) = guard.as_deref() else {
            return Ok(None);
        };
        let Some(fact) = sp.facts[off].as_ref() else {
            return Ok(None);
        };
        if r.released.load(Ordering::Acquire) {
            return Err(RELEASED_OWNER_ERR);
        }
        let fact = fact.to_fact()?;
        if let Some(b) = sp.bytes.as_deref() {
            if !entries_eq(&b[off], &bytes) {
                return Err(LIVE_MISMATCH_ERR);
            }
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
        let first_range = self.spans.partition_point(|s| s.end <= start);
        for (s, r) in self.spans[first_range..].iter().zip(&self.ranges[first_range..]) {
            if s.base >= end {
                break;
            }
            if !r.ever_non_empty.load(Ordering::Acquire)
                || r.non_empty.0.load(Ordering::Acquire) == 0
            {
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
                let guard = page.lock();
                let mut rem = page.mask.load(Ordering::Relaxed) & bits;
                let Some(sp) = guard.as_deref().filter(|_| rem != 0) else {
                    continue;
                };
                while rem != 0 {
                    let off = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    let Some(fact) = sp.facts[off].as_ref() else {
                        continue;
                    };
                    let addr = r.base + (p_base + off) * STRIDE;
                    let actual = unsafe { (addr as *const Entry).read_unaligned() };
                    let mismatch = sp
                        .bytes
                        .as_deref()
                        .is_some_and(|b| !entries_eq(&b[off], &actual));
                    let entry = if mismatch {
                        Err(LIVE_MISMATCH_ERR)
                    } else {
                        fact.to_fact().map(|f| (f, actual))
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
    fn compact_write_fact_size() {
        assert_eq!(size_of::<super::super::resource_heap::Write>(), 16);
        assert_eq!(
            size_of::<Option<StoredFact<super::super::resource_heap::Write>>>(),
            16
        );
    }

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
        assert_eq!(h.ranges[0].non_empty.0.load(Ordering::Acquire), 1);
        assert_eq!(h.ranges[0].pages[0].mask.load(Ordering::Acquire).count_ones(), 2);
        // Copy untracked slots 1..3 -> 4..6 inside the same partially-occupied page.
        unsafe { h.copy(at(4), at(1), 2) };
        assert_eq!(memory[4][0], 11);
        assert_eq!(memory[5][0], 12);
        assert_eq!(h.get(at(4), memory[4]), Ok(None));
        assert_eq!(h.get(at(0), memory[0]), Ok(Some(42)));
        assert_eq!(h.ranges[0].non_empty.0.load(Ordering::Acquire), 1);
        assert_eq!(h.ranges[0].pages[0].mask.load(Ordering::Acquire).count_ones(), 2);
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
        assert_eq!(h.ranges.iter().find(|r| r.base == dbase).unwrap().pages[0].mask.load(Ordering::Acquire).count_ones(), 6);
        // Copy a single tracked slot (count == 1) and a single untracked overwrite across heaps.
        unsafe { h.copy(dat(0), sat(2), 1) };
        assert_eq!(h.get(dat(0), dst_mem[0]), Ok(Some(102)));
        unsafe { h.copy(dat(0), sat(3), 1) };
        assert_eq!(h.get(dat(0), dst_mem[0]), Ok(None));
        assert_eq!(h.ranges.iter().find(|r| r.base == dbase).unwrap().pages[0].mask.load(Ordering::Acquire).count_ones(), 6);
        // `write_and_clear_cached` clears a tracked slot and leaves an untracked slot untouched.
        let hint = Cell::new(None);
        let fresh = [0x33u8; STRIDE];
        unsafe { h.write_and_clear_cached(dat(13), fresh, &hint) };
        assert_eq!(h.get(dat(13), fresh), Ok(None));
        unsafe { h.write_and_clear_cached(dat(14), fresh, &hint) };
        assert_eq!(h.get(dat(14), fresh), Ok(None));
        assert_eq!(h.ranges.iter().find(|r| r.base == dbase).unwrap().pages[0].mask.load(Ordering::Acquire).count_ones(), 5);
    }

    #[test]
    fn coalesced_empty_runs_preserve_forward_backward_overlap_and_tracked_slots() {
        let n = PAGE_SLOTS * 6;
        let mut mem = vec![[0u8; STRIDE]; n];
        for (i, slot) in mem.iter_mut().enumerate() {
            slot[0] = (i & 0xff) as u8;
            slot[1] = (i >> 8) as u8;
        }
        let base = mem.as_mut_ptr() as usize;
        let at = |i: usize| base + i * STRIDE;
        let mut h = Heaps::default();
        h.register(base, n);
        // Track one slot in page 2 (leaving pages 0, 1, 3, 4 empty across the copy).
        let tracked = PAGE_SLOTS * 2 + 5;
        h.put(at(tracked), mem[tracked], Ok(tracked));
        // Backward overlapping copy across 4 pages: [3 .. 3 + 260) -> [19 .. 19 + 260).
        let len = PAGE_SLOTS * 4 + 4;
        unsafe { h.copy(at(19), at(3), len) };
        for k in 0..len {
            let orig = 3 + k;
            assert_eq!(mem[19 + k][0], (orig & 0xff) as u8);
            assert_eq!(mem[19 + k][1], (orig >> 8) as u8);
        }
        assert_eq!(h.get(at(tracked + 16), mem[tracked + 16]), Ok(Some(tracked)));
        // Forward overlapping copy back across 4 pages: [19 ..) -> [3 ..).
        unsafe { h.copy(at(3), at(19), len) };
        for k in 0..len {
            let orig = 3 + k;
            assert_eq!(mem[orig][0], (orig & 0xff) as u8);
            assert_eq!(mem[orig][1], (orig >> 8) as u8);
        }
        assert_eq!(h.get(at(tracked), mem[tracked]), Ok(Some(tracked)));
        assert_eq!(h.get(at(tracked + 16), mem[tracked + 16]), Ok(None));
    }

    #[test]
    fn trust_bytes_compat_copy_preserves_facts_and_holes_without_shadow_bytes() {
        let n = PAGE_SLOTS * 2;
        let mut src_mem = vec![[0u8; STRIDE]; n];
        let mut dst_mem = vec![[0u8; STRIDE]; n];
        for (i, slot) in src_mem.iter_mut().enumerate() {
            slot[0] = (i & 0xff) as u8;
            slot[1] = 0x5a;
        }
        let sbase = src_mem.as_mut_ptr() as usize;
        let dbase = dst_mem.as_mut_ptr() as usize;
        let sat = |i: usize| sbase + i * STRIDE;
        let dat = |i: usize| dbase + i * STRIDE;
        let mut h = Heaps::default();
        h.register_with(sbase, n, false, true);
        h.register_with(dbase, n, true, true);
        // Page 0: dense (40/64 populated, triggering bulk copy_nonoverlapping).
        for i in 0..40 {
            h.put(sat(i), src_mem[i], Ok(i + 100));
        }
        // Page 1: sparse (2/64 populated, triggering bit-scan path).
        h.put(sat(PAGE_SLOTS + 3), src_mem[PAGE_SLOTS + 3], Ok(903));
        h.put(sat(PAGE_SLOTS + 17), src_mem[PAGE_SLOTS + 17], Ok(917));
        // Pre-populate a hole position in dst so we verify dense & sparse both clear it.
        h.put(dat(50), dst_mem[50], Ok(777));
        h.put(dat(PAGE_SLOTS + 5), dst_mem[PAGE_SLOTS + 5], Ok(778));

        let vis = unsafe { h.copy(dbase, sbase, n) };
        assert_eq!(vis, Some(true));
        for i in 0..n {
            assert_eq!(dst_mem[i], src_mem[i]);
        }
        for i in 0..40 {
            assert_eq!(h.get(dat(i), dst_mem[i]), Ok(Some(i + 100)));
        }
        assert_eq!(h.get(dat(50), dst_mem[50]), Ok(None));
        assert_eq!(h.get(dat(PAGE_SLOTS + 3), dst_mem[PAGE_SLOTS + 3]), Ok(Some(903)));
        assert_eq!(h.get(dat(PAGE_SLOTS + 5), dst_mem[PAGE_SLOTS + 5]), Ok(None));
        assert_eq!(h.get(dat(PAGE_SLOTS + 17), dst_mem[PAGE_SLOTS + 17]), Ok(Some(917)));
        // Confirm shadow bytes were never allocated under trust_bytes == true.
        let r = &h.ranges[h.ranges.iter().position(|r| r.base == dbase).unwrap()];
        for p in r.pages.iter() {
            let g = p.lock();
            assert!(g.as_deref().unwrap().bytes.is_none());
        }
        // Single-slot overwrite of a tracked slot with an untracked hole clears it.
        let vis1 = unsafe { h.copy(dat(10), sat(60), 1) };
        assert_eq!(vis1, Some(true));
        assert_eq!(h.get(dat(10), dst_mem[10]), Ok(None));
        // written_checked returns live bytes without shadow buffer.
        let checked = unsafe { h.written_checked(dat(PAGE_SLOTS), dat(PAGE_SLOTS + 20)) };
        assert_eq!(checked.len(), 2);
        assert_eq!(checked[0].0, dat(PAGE_SLOTS + 3));
        assert_eq!(checked[0].1, Ok((903, dst_mem[PAGE_SLOTS + 3])));
    }

    #[test]
    fn shared_heaps_concurrent_reads_and_snapshot_updates() {
        let shared: &'static SharedHeaps<usize> = Box::leak(Box::new(SharedHeaps::new()));
        assert!(shared.read().is_none());
        let mut backing = vec![vec![[0u8; STRIDE]; 8]; 4];
        let bases: Vec<usize> = backing.iter_mut().map(|v| v.as_mut_ptr() as usize).collect();
        shared.register_with(bases[0], 8, true, true);
        let done = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for tid in 0..4usize {
            let b0 = bases[0];
            let done = done.clone();
            threads.push(std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    let vis = shared.with_read_hints(|h, hints| unsafe {
                        h.copy_cached(b0 + (tid + 1) * STRIDE, b0, 1, &hints.res_copy)
                    });
                    assert_eq!(vis, Some(Some(true)));
                    // Verify nested re-entrant read guard restores slot cleanly.
                    let g1 = shared.read().unwrap();
                    let g2 = shared.read().unwrap();
                    assert!(g1.contains(b0) && g2.contains(b0));
                }
            }));
        }
        for round in 0..30 {
            let idx = 1 + (round % 3);
            shared.register_with(bases[idx], 8, false, true);
            shared.release(bases[idx]);
            shared.forget(bases[idx]);
        }
        done.store(true, Ordering::Relaxed);
        for t in threads {
            t.join().unwrap();
        }
        shared.forget(bases[0]);
        assert!(shared.read().is_none());
    }
}
