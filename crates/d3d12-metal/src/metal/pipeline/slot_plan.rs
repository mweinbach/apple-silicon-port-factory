//! Precompiled root-signature + PSO slot-lookup plans (`SlotPlan` / `StageSlotPlans`).
//!
//! Each `SlotPlan` is compiled ONCE at pipeline creation time from a stage's
//! `ComputeAccess` slot list (`uav_slots`, `read_slots`, `bounded_read_slots`),
//! eliminating per-`CommandList` dynamic plan caches while supporting:
//! - single-pass in-place `extract_and_match_compact` / `extract_and_match_full`
//!   (zero-write on cache hit, zero second descriptor-heap pass on cache miss),
//! - 2-word compact descriptors for graphics (`spans == None`, skipping `meta`
//!   loads whenever `gpu_va == 0 || tex_id == 0`),
//! - lock-free resolution via per-`CommandList` `BufVaCache` + `TexIdCache` with
//!   a register-local 64-bit bloom filter for O(1) dedup before falling back to
//!   `ResRegistry::read()`.

use crate::metal::binding::RootState;
use crate::metal::pipeline::{ComputeAccess, ComputeBind};
use crate::metal::resource::{
    push_subrange, BufVaCache, ResRegistry, SubRange, TexIdCache,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

static NEXT_PSO_UID: AtomicU64 = AtomicU64::new(1);

/// Allocate a process-wide unique non-zero pipeline ID (immune to pointer-reuse ABA).
#[inline]
pub(crate) fn next_pso_uid() -> u64 {
    NEXT_PSO_UID.fetch_add(1, Ordering::Relaxed)
}

/// 64-bit single-bit bloom hash for O(1) duplicate suppression inside slot resolution.
#[inline(always)]
pub(crate) fn slot_bloom_bit(r: usize) -> u64 {
    let h = (r as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58;
    1u64 << h
}

/// Append unique non-zero keys from `src` into `out` using a 4-register recent-key
/// filter plus a register-local 64-bit bloom mask, eliminating O(N) scans on
/// interleaved mega-buffer duplicates.
#[inline]
pub(crate) fn dedup_keys_into(src: &[usize], out: &mut Vec<usize>, bloom: &mut u64) {
    let mut r0 = 0usize;
    let mut r1 = 0usize;
    let mut r2 = 0usize;
    let mut r3 = 0usize;
    for &k in src {
        if k == 0 || k == r0 || k == r1 || k == r2 || k == r3 {
            continue;
        }
        let bit = slot_bloom_bit(k);
        if (*bloom & bit) == 0 {
            *bloom |= bit;
            out.push(k);
        } else if !out.contains(&k) {
            out.push(k);
        }
        r3 = r2;
        r2 = r1;
        r1 = r0;
        r0 = k;
    }
}

/// Result of [`SlotPlan::extract_and_resolve_compact_incremental`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompactIncrementalOutcome {
    /// `true` iff every non-zero descriptor resolved lock-free into `slot_keys`.
    pub(crate) all_lockfree: bool,
    /// `true` iff at least one slot's resolved resource key changed (or keys were cold).
    pub(crate) keys_changed: bool,
    /// `true` iff any non-zero buffer VA was observed during this pass.
    pub(crate) used_buf: bool,
    /// `true` iff any non-zero texture ID was observed during this pass.
    pub(crate) used_tex: bool,
}

/// Append `key` to `out` if not already present, using register-local `bloom`
/// to avoid O(N) linear scans on unique keys.
#[inline(always)]
fn push_unique_bloom(out: &mut Vec<usize>, bloom: &mut u64, key: usize) {
    if out.last() == Some(&key) {
        return;
    }
    let bit = slot_bloom_bit(key);
    if (*bloom & bit) == 0 {
        *bloom |= bit;
        out.push(key);
    } else if !out.contains(&key) {
        out.push(key);
    }
}

/// One compiled slot-extraction operation inside a [`SlotPlan`].
#[derive(Clone, Copy, Debug)]
pub(crate) enum SlotOp {
    /// Root CBV/SRV/UAV virtual address from root parameter `param` (1 `u64` token).
    RootVa { param: u16 },
    /// Coalesced run of consecutive descriptor-table entries sharing `param`, with
    /// precomputed `[min_off, max_end_off)` bounds so heap0 range checks and root
    /// parameter reads happen ONCE per table run instead of once per descriptor.
    TableRun {
        param: u16,
        /// `true` iff `offsets[off_start..off_start + off_len]` are strictly
        /// ascending 24-byte-contiguous starting at `min_off`.
        contig: bool,
        min_off: u64,
        max_end_off: u64,
        off_start: u32,
        off_len: u32,
    },
}

/// Maximum deduplicated root parameters snapshotted inline per graphics stage
/// for O(1) bind-cache validation without re-reading write-combined `heap0`.
pub(crate) const MAX_STAGE_TRACKED_PARAMS: usize = 8;

/// Precompiled set of unique root parameters referenced by a stage's active
/// [`SlotPlan`]s (`uav`, `bounded_read`, or both).
#[derive(Clone, Copy, Default)]
pub(crate) struct TrackedRootParams {
    pub(crate) params: [u16; MAX_STAGE_TRACKED_PARAMS],
    pub(crate) len: u8,
    pub(crate) overflow: bool,
    pub(crate) has_table_ops: bool,
}

impl TrackedRootParams {
    fn from_plans(a: Option<&SlotPlan>, b: Option<&SlotPlan>) -> Self {
        let mut out = Self::default();
        for plan in [a, b].into_iter().flatten() {
            if !plan.valid {
                out.overflow = true;
            }
            if plan.has_table_ops {
                out.has_table_ops = true;
            }
            for &op in &plan.ops {
                let p = match op {
                    SlotOp::RootVa { param } | SlotOp::TableRun { param, .. } => param,
                };
                if out.overflow {
                    continue;
                }
                let n = out.len as usize;
                if out.params[..n].contains(&p) {
                    continue;
                }
                if n < MAX_STAGE_TRACKED_PARAMS {
                    out.params[n] = p;
                    out.len += 1;
                } else {
                    out.overflow = true;
                }
            }
        }
        out
    }

    /// Snapshot current `root.param_u64(p)` values into `dst`. Returns `false` if
    /// more than [`MAX_STAGE_TRACKED_PARAMS`] parameters are referenced or any
    /// referenced parameter is unavailable in `root`.
    #[inline]
    pub(crate) fn capture_u64s(
        &self,
        root: &RootState,
        dst: &mut [u64; MAX_STAGE_TRACKED_PARAMS],
    ) -> bool {
        if self.overflow {
            return false;
        }
        let n = self.len as usize;
        for k in 0..n {
            let Some(v) = root.param_u64(self.params[k] as usize) else {
                return false;
            };
            dst[k] = v;
        }
        true
    }

    /// Check whether every root parameter referenced by this stage still holds the
    /// exact same 64-bit value as `expected`.
    #[inline]
    pub(crate) fn matches_u64s(
        &self,
        root: &RootState,
        expected: &[u64; MAX_STAGE_TRACKED_PARAMS],
    ) -> bool {
        if self.overflow {
            return false;
        }
        let n = self.len as usize;
        for k in 0..n {
            if root.param_u64(self.params[k] as usize) != Some(expected[k]) {
                return false;
            }
        }
        true
    }
}

/// Per-`TableRun` cached GPU base + descriptor-heap stripe snapshot for O(1)
/// skipping of unchanged descriptor tables inside [`SlotPlan::extract_and_resolve_compact_incremental`]
/// and stage-level fast-path validation.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct TableRunSnap {
    pub(crate) base_gpu: u64,
    pub(crate) stripe_mask: u64,
    pub(crate) stripe_sum: u64,
    pub(crate) used_buf: bool,
    pub(crate) used_tex: bool,
}

impl TableRunSnap {
    pub(crate) const ZERO: Self = Self {
        base_gpu: 0,
        stripe_mask: 0,
        stripe_sum: 0,
        used_buf: false,
        used_tex: false,
    };
}

/// Precompiled slot-lookup plan for one stage slot list (`uav_slots`, `read_slots`,
/// or `bounded_read_slots`).
#[derive(Clone)]
pub(crate) struct SlotPlan {
    pub(crate) valid: bool,
    pub(crate) has_table_ops: bool,
    pub(crate) table_run_count: usize,
    /// Full token count (1 `u64` per `RootVa`, 3 `u64`s per `TableEntry`, including
    /// byte-length metadata needed for buffer sub-range spans).
    pub(crate) total_tokens: usize,
    /// Compact token count (1 `u64` per `RootVa`, 2 `u64`s `[gpu_va, eff_tex_id]` per
    /// `TableEntry`) used whenever sub-range spans are not requested (all graphics stages).
    pub(crate) total_tokens_compact: usize,
    pub(crate) ops: Vec<SlotOp>,
    pub(crate) offsets: Vec<u64>,
}

impl Default for SlotPlan {
    #[inline]
    fn default() -> Self {
        Self::empty()
    }
}

impl SlotPlan {
    #[inline]
    pub(crate) const fn empty() -> Self {
        Self {
            valid: true,
            has_table_ops: false,
            table_run_count: 0,
            total_tokens: 0,
            total_tokens_compact: 0,
            ops: Vec::new(),
            offsets: Vec::new(),
        }
    }

    pub(crate) fn compile(slots: &[ComputeBind]) -> Self {
        let mut plan = Self::empty();
        if !slots.is_empty() {
            plan.compile_into(slots);
        }
        plan
    }

    pub(crate) fn compile_into(&mut self, slots: &[ComputeBind]) {
        self.ops.clear();
        self.offsets.clear();
        self.total_tokens = 0;
        self.total_tokens_compact = 0;
        self.valid = true;
        self.has_table_ops = false;
        self.table_run_count = 0;
        for &slot in slots {
            match slot {
                ComputeBind::RootVa { param } => {
                    self.ops.push(SlotOp::RootVa { param });
                    self.total_tokens += 1;
                    self.total_tokens_compact += 1;
                }
                ComputeBind::TableEntry { param, byte_offset } => {
                    self.has_table_ops = true;
                    let Some(end_off) = byte_offset.checked_add(24) else {
                        self.valid = false;
                        return;
                    };
                    if let Some(SlotOp::TableRun {
                        param: prev_p,
                        contig,
                        min_off,
                        max_end_off,
                        off_len,
                        ..
                    }) = self.ops.last_mut()
                    {
                        if *prev_p == param {
                            let expected_next = (*min_off).wrapping_add((*off_len as u64) * 24);
                            *contig &= byte_offset == expected_next;
                            *min_off = (*min_off).min(byte_offset);
                            *max_end_off = (*max_end_off).max(end_off);
                            *off_len += 1;
                            self.offsets.push(byte_offset);
                            self.total_tokens += 3;
                            self.total_tokens_compact += 2;
                            continue;
                        }
                    }
                    let off_start = self.offsets.len() as u32;
                    self.offsets.push(byte_offset);
                    self.ops.push(SlotOp::TableRun {
                        param,
                        contig: true,
                        min_off: byte_offset,
                        max_end_off: end_off,
                        off_start,
                        off_len: 1,
                    });
                    self.table_run_count += 1;
                    self.total_tokens += 3;
                    self.total_tokens_compact += 2;
                }
            }
        }
    }

    /// Single-pass fused compact match + incremental lock-free resolution for
    /// `spans == None` (graphics VS/PS), with per-`TableRun` O(1) skipping when
    /// `can_skip_runs` is true and a run's root handle + 64 KiB descriptor stripes
    /// are unchanged.
    ///
    /// `tokens` and `slot_keys` must both have length `self.total_tokens_compact`,
    /// and `run_snaps` must have length `self.table_run_count`.
    /// When `can_reuse_keys == true`:
    /// - unchanged `TableRun`s skip ALL descriptor-heap reads via `run_snaps`;
    /// - unchanged descriptor tokens skip `va_cache` / `tex_cache` lookups entirely;
    /// - changed buffer VAs that resolve to the SAME mega-buffer key leave
    ///   `keys_changed == false`, skipping `stage.exact` rebuilds and encoder re-commits.
    /// If any lookup misses cache, `all_lockfree` becomes `false` while the remaining
    /// tokens are still extracted in the same single pass so the `ResRegistry` fallback
    /// never re-reads `heap0`.
    ///
    /// Returns `None` if extraction failed (missing root param or out-of-range `heap0`).
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(crate) fn extract_and_resolve_compact_incremental(
        &self,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        buf_gen: u64,
        tex_gen: u64,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        tokens: &mut [u64],
        slot_keys: &mut [usize],
        run_snaps: &mut [TableRunSnap],
        can_reuse_keys: bool,
        can_skip_runs: bool,
    ) -> Option<CompactIncrementalOutcome> {
        let len = self.total_tokens_compact;
        if !self.valid
            || tokens.len() != len
            || slot_keys.len() != len
            || run_snaps.len() != self.table_run_count
        {
            return None;
        }
        let mut all_lockfree = true;
        let mut keys_changed = !can_reuse_keys;
        let mut any_buf_or = 0u64;
        let mut any_tex_or = 0u64;
        let mut pos = 0usize;
        let mut run_idx = 0usize;
        for &op in &self.ops {
            match op {
                SlotOp::RootVa { param } => {
                    let va = root.param_u64(param as usize)?;
                    any_buf_or |= va;
                    if can_reuse_keys && tokens[pos] == va {
                        pos += 1;
                        continue;
                    }
                    tokens[pos] = va;
                    if va == 0 {
                        if slot_keys[pos] != 0 {
                            slot_keys[pos] = 0;
                            keys_changed = true;
                        }
                    } else if all_lockfree {
                        if let Some((_, _, key)) = va_cache.lookup(buf_gen, va) {
                            if slot_keys[pos] != key {
                                slot_keys[pos] = key;
                                keys_changed = true;
                            }
                        } else {
                            all_lockfree = false;
                        }
                    }
                    pos += 1;
                }
                SlotOp::TableRun {
                    param,
                    contig,
                    min_off,
                    max_end_off,
                    off_start,
                    off_len,
                } => {
                    let run_slot = &mut run_snaps[run_idx];
                    run_idx += 1;
                    let base_gpu = root.param_u64(param as usize)?;
                    let n = off_len as usize;
                    let words = n * 2;
                    if base_gpu == 0 {
                        if !(can_skip_runs && run_slot.base_gpu == 0 && run_slot.stripe_mask == 0) {
                            for i in pos..pos + words {
                                if !can_reuse_keys || tokens[i] != 0 {
                                    tokens[i] = 0;
                                    if slot_keys[i] != 0 {
                                        slot_keys[i] = 0;
                                        keys_changed = true;
                                    }
                                }
                            }
                        }
                        *run_slot = TableRunSnap::ZERO;
                        pos += words;
                        continue;
                    }
                    if can_skip_runs
                        && run_slot.base_gpu == base_gpu
                        && run_slot.stripe_mask != 0
                        && crate::metal::descriptor::desc_stripe_sum(run_slot.stripe_mask)
                            == run_slot.stripe_sum
                    {
                        if run_slot.used_buf {
                            any_buf_or |= 1;
                        }
                        if run_slot.used_tex {
                            any_tex_or |= 1;
                        }
                        pos += words;
                        continue;
                    }
                    let (hbase, hlen, hcpu) = heap0?;
                    let h_end = hbase.saturating_add(hlen);
                    let lo_gpu = base_gpu.checked_add(min_off)?;
                    let hi_gpu = base_gpu.checked_add(max_end_off)?;
                    if lo_gpu < hbase || hi_gpu > h_end {
                        return None;
                    }
                    let base_lo_cpu = hcpu + (lo_gpu - hbase) as usize;
                    let offs = &self.offsets[off_start as usize..off_start as usize + n];
                    // 2-hit hysteresis: only acquire-load `DESC_STRIPES` (which
                    // may sit Modified on `Render Thread`'s core for per-draw
                    // ring tables) once the same `base_gpu` repeats for this
                    // stage header (callers zero `run_snaps` when invalid).
                    // `stripe_mask == 0` with `base_gpu != 0` keeps the run
                    // unarmed so the next matching draw reads live `heap0`
                    // bytes before arming fast-skip.
                    let (run_mask, run_sum) = if run_slot.base_gpu == base_gpu {
                        let span = (hi_gpu - lo_gpu) as usize;
                        let m = if n <= 8 && span > 65_536 {
                            let mut m = 0u64;
                            for &byte_offset in offs {
                                m |= crate::metal::descriptor::cpu_range_stripe_mask(
                                    base_lo_cpu + (byte_offset - min_off) as usize,
                                    24,
                                );
                            }
                            m
                        } else {
                            crate::metal::descriptor::cpu_range_stripe_mask(base_lo_cpu, span)
                        };
                        (m, crate::metal::descriptor::desc_stripe_sum(m))
                    } else {
                        (0, 0)
                    };
                    #[cfg(target_arch = "aarch64")]
                    #[inline(always)]
                    unsafe fn prefetch_read(ptr: *const u8) {
                        unsafe {
                            core::arch::asm!(
                                "prfm pldl1keep, [{p}]",
                                p = in(reg) ptr,
                                options(nostack, readonly, preserves_flags),
                            );
                        }
                    }
                    #[cfg(not(target_arch = "aarch64"))]
                    #[inline(always)]
                    unsafe fn prefetch_read(_ptr: *const u8) {}
                    #[allow(clippy::too_many_arguments)]
                    #[inline(always)]
                    unsafe fn scan_table_run<const REUSE: bool, const PREF: bool, const CONTIG: bool>(
                        base_lo_cpu: usize,
                        min_off: u64,
                        offs: &[u64],
                        buf_gen: u64,
                        tex_gen: u64,
                        va_cache: &mut BufVaCache,
                        tex_cache: &mut TexIdCache,
                        mut tok_ptr: *mut u64,
                        mut key_ptr: *mut usize,
                        all_lockfree: &mut bool,
                        keys_changed: &mut bool,
                    ) -> (u64, u64) {
                        let n = offs.len();
                        let mut run_buf_or = 0u64;
                        let mut run_tex_or = 0u64;
                        let mut p_cur = base_lo_cpu as *const u64;
                        if PREF {
                            if CONTIG {
                                for k in 0..4 {
                                    prefetch_read((p_cur.add(k * 3)) as *const u8);
                                }
                            } else {
                                for k in 0..4 {
                                    let pf = (base_lo_cpu
                                        + (*offs.get_unchecked(k) - min_off) as usize)
                                        as *const u8;
                                    prefetch_read(pf);
                                }
                            }
                        }
                        for idx in 0..n {
                            let p = if CONTIG {
                                if PREF && idx + 4 < n {
                                    prefetch_read((p_cur.add(12)) as *const u8);
                                }
                                let cur = p_cur;
                                p_cur = p_cur.add(3);
                                cur
                            } else {
                                if PREF && idx + 4 < n {
                                    let pf = (base_lo_cpu
                                        + (*offs.get_unchecked(idx + 4) - min_off) as usize)
                                        as *const u8;
                                    prefetch_read(pf);
                                }
                                let byte_offset = *offs.get_unchecked(idx);
                                (base_lo_cpu + (byte_offset - min_off) as usize) as *const u64
                            };
                            let gpu_va = p.read_unaligned();
                            let mut tex_id = p.add(1).read_unaligned();
                            if gpu_va != 0 && tex_id != 0 && (p.add(2).read_unaligned() >> 63) != 0
                            {
                                tex_id = 0;
                            }
                            run_buf_or |= gpu_va;
                            run_tex_or |= tex_id;
                            if REUSE {
                                // Fast single-branch skip for unchanged descriptor slots (zero
                                // cache lookups, zero writes).
                                let old_va = *tok_ptr;
                                let old_tid = *tok_ptr.add(1);
                                if ((old_va ^ gpu_va) | (old_tid ^ tex_id)) != 0 {
                                    if old_va != gpu_va {
                                        *tok_ptr = gpu_va;
                                        if gpu_va == 0 {
                                            if *key_ptr != 0 {
                                                *key_ptr = 0;
                                                *keys_changed = true;
                                            }
                                        } else if *all_lockfree {
                                            if let Some((_, _, key)) =
                                                va_cache.lookup(buf_gen, gpu_va)
                                            {
                                                if *key_ptr != key {
                                                    *key_ptr = key;
                                                    *keys_changed = true;
                                                }
                                            } else {
                                                *all_lockfree = false;
                                            }
                                        }
                                    }
                                    if old_tid != tex_id {
                                        *tok_ptr.add(1) = tex_id;
                                        if tex_id == 0 {
                                            if *key_ptr.add(1) != 0 {
                                                *key_ptr.add(1) = 0;
                                                *keys_changed = true;
                                            }
                                        } else if *all_lockfree {
                                            if let Some(rk) = tex_cache.lookup(tex_gen, tex_id) {
                                                if *key_ptr.add(1) != rk {
                                                    *key_ptr.add(1) = rk;
                                                    *keys_changed = true;
                                                }
                                            } else {
                                                *all_lockfree = false;
                                            }
                                        }
                                    }
                                }
                            } else {
                                *tok_ptr = gpu_va;
                                *tok_ptr.add(1) = tex_id;
                                if *all_lockfree {
                                    let bk = if gpu_va == 0 {
                                        0
                                    } else if let Some((_, _, key)) =
                                        va_cache.lookup(buf_gen, gpu_va)
                                    {
                                        key
                                    } else {
                                        *all_lockfree = false;
                                        0
                                    };
                                    let tk = if tex_id == 0 || !*all_lockfree {
                                        0
                                    } else if let Some(rk) = tex_cache.lookup(tex_gen, tex_id) {
                                        rk
                                    } else {
                                        *all_lockfree = false;
                                        0
                                    };
                                    *key_ptr = bk;
                                    *key_ptr.add(1) = tk;
                                }
                            }
                            tok_ptr = tok_ptr.add(2);
                            key_ptr = key_ptr.add(2);
                        }
                        (run_buf_or, run_tex_or)
                    }
                    // SAFETY: `tokens.len() == slot_keys.len() == self.total_tokens_compact`
                    // guarantees `pos + words <= len`, and `lo_gpu >= hbase && hi_gpu <= h_end`
                    // guarantees every `[base_gpu + byte_offset, +24)` lies inside `heap0`.
                    // Gate manual `prfm` to runs longer than 8 entries (Apple Silicon's 128 B
                    // cache lines and hardware prefetcher already cover short tables).
                    let (run_buf_or, run_tex_or) = unsafe {
                        let tok_ptr = tokens.as_mut_ptr().add(pos);
                        let key_ptr = slot_keys.as_mut_ptr().add(pos);
                        match (can_reuse_keys, n > 8, contig) {
                            (true, false, true) => scan_table_run::<true, false, true>(
                                base_lo_cpu, min_off, offs, buf_gen, tex_gen, va_cache, tex_cache,
                                tok_ptr, key_ptr, &mut all_lockfree, &mut keys_changed,
                            ),
                            (true, false, false) => scan_table_run::<true, false, false>(
                                base_lo_cpu, min_off, offs, buf_gen, tex_gen, va_cache, tex_cache,
                                tok_ptr, key_ptr, &mut all_lockfree, &mut keys_changed,
                            ),
                            (true, true, true) => scan_table_run::<true, true, true>(
                                base_lo_cpu, min_off, offs, buf_gen, tex_gen, va_cache, tex_cache,
                                tok_ptr, key_ptr, &mut all_lockfree, &mut keys_changed,
                            ),
                            (true, true, false) => scan_table_run::<true, true, false>(
                                base_lo_cpu, min_off, offs, buf_gen, tex_gen, va_cache, tex_cache,
                                tok_ptr, key_ptr, &mut all_lockfree, &mut keys_changed,
                            ),
                            (false, false, true) => scan_table_run::<false, false, true>(
                                base_lo_cpu, min_off, offs, buf_gen, tex_gen, va_cache, tex_cache,
                                tok_ptr, key_ptr, &mut all_lockfree, &mut keys_changed,
                            ),
                            (false, false, false) => scan_table_run::<false, false, false>(
                                base_lo_cpu, min_off, offs, buf_gen, tex_gen, va_cache, tex_cache,
                                tok_ptr, key_ptr, &mut all_lockfree, &mut keys_changed,
                            ),
                            (false, true, true) => scan_table_run::<false, true, true>(
                                base_lo_cpu, min_off, offs, buf_gen, tex_gen, va_cache, tex_cache,
                                tok_ptr, key_ptr, &mut all_lockfree, &mut keys_changed,
                            ),
                            (false, true, false) => scan_table_run::<false, true, false>(
                                base_lo_cpu, min_off, offs, buf_gen, tex_gen, va_cache, tex_cache,
                                tok_ptr, key_ptr, &mut all_lockfree, &mut keys_changed,
                            ),
                        }
                    };
                    any_buf_or |= run_buf_or;
                    any_tex_or |= run_tex_or;
                    *run_slot = TableRunSnap {
                        base_gpu,
                        stripe_mask: run_mask,
                        stripe_sum: run_sum,
                        used_buf: run_buf_or != 0,
                        used_tex: run_tex_or != 0,
                    };
                    pos += words;
                }
            }
        }
        Some(CompactIncrementalOutcome {
            all_lockfree,
            keys_changed,
            used_buf: any_buf_or != 0,
            used_tex: any_tex_or != 0,
        })
    }

    /// Single-pass compact match+extract for `spans == None` (kept for tests).
    #[cfg(test)]
    #[inline]
    pub(crate) fn extract_and_match_compact(
        &self,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        tokens: &mut [u64],
    ) -> Option<bool> {
        if !self.valid || tokens.len() != self.total_tokens_compact {
            return None;
        }
        let mut matched = true;
        let mut pos = 0usize;
        for &op in &self.ops {
            match op {
                SlotOp::RootVa { param } => {
                    let va = root.param_u64(param as usize)?;
                    if tokens[pos] != va {
                        tokens[pos] = va;
                        matched = false;
                    }
                    pos += 1;
                }
                SlotOp::TableRun {
                    param,
                    contig: _,
                    min_off,
                    max_end_off,
                    off_start,
                    off_len,
                } => {
                    let base_gpu = root.param_u64(param as usize)?;
                    let n = off_len as usize;
                    let words = n * 2;
                    if base_gpu == 0 {
                        for t in &mut tokens[pos..pos + words] {
                            if *t != 0 {
                                *t = 0;
                                matched = false;
                            }
                        }
                        pos += words;
                        continue;
                    }
                    let (hbase, hlen, hcpu) = heap0?;
                    let h_end = hbase.saturating_add(hlen);
                    let lo_gpu = base_gpu.checked_add(min_off)?;
                    let hi_gpu = base_gpu.checked_add(max_end_off)?;
                    if lo_gpu < hbase || hi_gpu > h_end {
                        return None;
                    }
                    let base_lo_cpu = hcpu + (lo_gpu - hbase) as usize;
                    let offs = &self.offsets[off_start as usize..off_start as usize + n];
                    // SAFETY: `tokens.len() == self.total_tokens_compact` guarantees
                    // `pos + words <= tokens.len()`, and `lo_gpu >= hbase && hi_gpu <= h_end`
                    // guarantees every `[base_gpu + byte_offset, +24)` lies inside `heap0`.
                    unsafe {
                        let mut dst = tokens.as_mut_ptr().add(pos);
                        for &byte_offset in offs {
                            let p = (base_lo_cpu + (byte_offset - min_off) as usize) as *const u64;
                            let gpu_va = p.read_unaligned();
                            let mut tex_id = p.add(1).read_unaligned();
                            if gpu_va != 0 && tex_id != 0 && (p.add(2).read_unaligned() >> 63) != 0 {
                                tex_id = 0;
                            }
                            if *dst != gpu_va || *dst.add(1) != tex_id {
                                *dst = gpu_va;
                                *dst.add(1) = tex_id;
                                matched = false;
                            }
                            dst = dst.add(2);
                        }
                    }
                    pos += words;
                }
            }
        }
        Some(matched)
    }

    /// Cold/resized compact token extraction appending `self.total_tokens_compact` words.
    #[cfg(test)]
    #[inline]
    pub(crate) fn extract_tokens_compact(
        &self,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        tokens: &mut Vec<u64>,
    ) -> bool {
        if !self.valid {
            return false;
        }
        tokens.reserve(self.total_tokens_compact);
        for &op in &self.ops {
            match op {
                SlotOp::RootVa { param } => {
                    let Some(va) = root.param_u64(param as usize) else {
                        return false;
                    };
                    tokens.push(va);
                }
                SlotOp::TableRun {
                    param,
                    contig: _,
                    min_off,
                    max_end_off,
                    off_start,
                    off_len,
                } => {
                    let Some(base_gpu) = root.param_u64(param as usize) else {
                        return false;
                    };
                    let n = off_len as usize;
                    if base_gpu == 0 {
                        tokens.resize(tokens.len() + n * 2, 0);
                        continue;
                    }
                    let Some((hbase, hlen, hcpu)) = heap0 else {
                        return false;
                    };
                    let h_end = hbase.saturating_add(hlen);
                    let Some(lo_gpu) = base_gpu.checked_add(min_off) else {
                        return false;
                    };
                    let Some(hi_gpu) = base_gpu.checked_add(max_end_off) else {
                        return false;
                    };
                    if lo_gpu < hbase || hi_gpu > h_end {
                        return false;
                    }
                    let base_lo_cpu = hcpu + (lo_gpu - hbase) as usize;
                    let offs = &self.offsets[off_start as usize..off_start as usize + n];
                    unsafe {
                        let cur_len = tokens.len();
                        let mut dst = tokens.as_mut_ptr().add(cur_len);
                        for &byte_offset in offs {
                            let p = (base_lo_cpu + (byte_offset - min_off) as usize) as *const u64;
                            let gpu_va = p.read_unaligned();
                            let mut tex_id = p.add(1).read_unaligned();
                            if gpu_va != 0 && tex_id != 0 && (p.add(2).read_unaligned() >> 63) != 0 {
                                tex_id = 0;
                            }
                            dst.write(gpu_va);
                            dst.add(1).write(tex_id);
                            dst = dst.add(2);
                        }
                        tokens.set_len(cur_len + n * 2);
                    }
                }
            }
        }
        true
    }

    /// Single-pass full (3-word) match+extract for compute dispatches (preserving
    /// low-32-bit buffer byte length + bit-63 typed-buffer flag).
    #[inline]
    pub(crate) fn extract_and_match_full(
        &self,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        tokens: &mut [u64],
    ) -> Option<bool> {
        if !self.valid || tokens.len() != self.total_tokens {
            return None;
        }
        let mut matched = true;
        let mut pos = 0usize;
        for &op in &self.ops {
            match op {
                SlotOp::RootVa { param } => {
                    let va = root.param_u64(param as usize)?;
                    if tokens[pos] != va {
                        tokens[pos] = va;
                        matched = false;
                    }
                    pos += 1;
                }
                SlotOp::TableRun {
                    param,
                    contig: _,
                    min_off,
                    max_end_off,
                    off_start,
                    off_len,
                } => {
                    let base_gpu = root.param_u64(param as usize)?;
                    let n = off_len as usize;
                    let words = n * 3;
                    if base_gpu == 0 {
                        for t in &mut tokens[pos..pos + words] {
                            if *t != 0 {
                                *t = 0;
                                matched = false;
                            }
                        }
                        pos += words;
                        continue;
                    }
                    let (hbase, hlen, hcpu) = heap0?;
                    let h_end = hbase.saturating_add(hlen);
                    let lo_gpu = base_gpu.checked_add(min_off)?;
                    let hi_gpu = base_gpu.checked_add(max_end_off)?;
                    if lo_gpu < hbase || hi_gpu > h_end {
                        return None;
                    }
                    let base_lo_cpu = hcpu + (lo_gpu - hbase) as usize;
                    let offs = &self.offsets[off_start as usize..off_start as usize + n];
                    unsafe {
                        let mut dst = tokens.as_mut_ptr().add(pos);
                        for &byte_offset in offs {
                            let p = (base_lo_cpu + (byte_offset - min_off) as usize) as *const u64;
                            let gpu_va = p.read_unaligned();
                            let tex_id = p.add(1).read_unaligned();
                            let meta = p.add(2).read_unaligned() & 0x8000_0000_ffff_ffff;
                            if *dst != gpu_va || *dst.add(1) != tex_id || *dst.add(2) != meta {
                                *dst = gpu_va;
                                *dst.add(1) = tex_id;
                                *dst.add(2) = meta;
                                matched = false;
                            }
                            dst = dst.add(3);
                        }
                    }
                    pos += words;
                }
            }
        }
        Some(matched)
    }

    /// Zero-copy check that the live `root` + `heap0` descriptors match `expected`
    /// token-for-token (kept for unit tests).
    #[cfg(test)]
    #[inline]
    pub(crate) fn tokens_match(
        &self,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        expected: &[u64],
    ) -> bool {
        if !self.valid || expected.len() != self.total_tokens {
            return false;
        }
        let mut copy = expected.to_vec();
        self.extract_and_match_full(root, heap0, &mut copy) == Some(true)
    }

    /// Extract full 3-word descriptor-table / root-VA tokens into `tokens`, preserving
    /// exact token order and failure semantics of `extract_compute_slot_tokens`.
    #[inline]
    pub(crate) fn extract_tokens(
        &self,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        tokens: &mut Vec<u64>,
    ) -> bool {
        if !self.valid {
            return false;
        }
        tokens.reserve(self.total_tokens);
        for &op in &self.ops {
            match op {
                SlotOp::RootVa { param } => {
                    let Some(va) = root.param_u64(param as usize) else {
                        return false;
                    };
                    tokens.push(va);
                }
                SlotOp::TableRun {
                    param,
                    contig: _,
                    min_off,
                    max_end_off,
                    off_start,
                    off_len,
                } => {
                    let Some(base_gpu) = root.param_u64(param as usize) else {
                        return false;
                    };
                    let n = off_len as usize;
                    if base_gpu == 0 {
                        tokens.resize(tokens.len() + n * 3, 0);
                        continue;
                    }
                    let Some((hbase, hlen, hcpu)) = heap0 else {
                        return false;
                    };
                    let h_end = hbase.saturating_add(hlen);
                    let Some(lo_gpu) = base_gpu.checked_add(min_off) else {
                        return false;
                    };
                    let Some(hi_gpu) = base_gpu.checked_add(max_end_off) else {
                        return false;
                    };
                    if lo_gpu < hbase || hi_gpu > h_end {
                        return false;
                    }
                    let base_lo_cpu = hcpu + (lo_gpu - hbase) as usize;
                    let offs = &self.offsets[off_start as usize..off_start as usize + n];
                    unsafe {
                        let cur_len = tokens.len();
                        let mut dst = tokens.as_mut_ptr().add(cur_len);
                        for &byte_offset in offs {
                            let p = (base_lo_cpu + (byte_offset - min_off) as usize) as *const u64;
                            let gpu_va = p.read_unaligned();
                            let tex_id = p.add(1).read_unaligned();
                            let meta = p.add(2).read_unaligned() & 0x8000_0000_ffff_ffff;
                            dst.write(gpu_va);
                            dst.add(1).write(tex_id);
                            dst.add(2).write(meta);
                            dst = dst.add(3);
                        }
                        tokens.set_len(cur_len + n * 3);
                    }
                }
            }
        }
        true
    }

    /// Lock-free resolution of compact 2-word tokens directly appending into `out`
    /// using register-local `bloom` dedup (kept for tests).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(crate) fn try_resolve_compact_lockfree_append(
        &self,
        buf_gen: u64,
        tex_gen: u64,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        toks: &[u64],
        out: &mut Vec<usize>,
        bloom: &mut u64,
    ) -> Option<(bool, bool)> {
        if !self.valid || toks.len() != self.total_tokens_compact {
            return None;
        }
        let mut used_buf = false;
        let mut used_tex = false;
        let mut pos = 0usize;
        for &op in &self.ops {
            match op {
                SlotOp::RootVa { .. } => {
                    let va = toks[pos];
                    pos += 1;
                    if va != 0 {
                        used_buf = true;
                        let (_, _, key) = va_cache.lookup(buf_gen, va)?;
                        if key != 0 {
                            push_unique_bloom(out, bloom, key);
                        }
                    }
                }
                SlotOp::TableRun { off_len, .. } => {
                    let end_pos = pos + (off_len as usize) * 2;
                    while pos < end_pos {
                        let gpu_va = toks[pos];
                        let tex_id = toks[pos + 1];
                        pos += 2;
                        if gpu_va != 0 {
                            used_buf = true;
                            let (_, _, key) = va_cache.lookup(buf_gen, gpu_va)?;
                            if key != 0 {
                                push_unique_bloom(out, bloom, key);
                            }
                            if tex_id != 0 {
                                used_tex = true;
                                let rk = tex_cache.lookup(tex_gen, tex_id)?;
                                if rk != 0 {
                                    push_unique_bloom(out, bloom, rk);
                                }
                            }
                        } else if tex_id != 0 {
                            used_tex = true;
                            let rk = tex_cache.lookup(tex_gen, tex_id)?;
                            if rk != 0 {
                                push_unique_bloom(out, bloom, rk);
                            }
                        }
                    }
                }
            }
        }
        Some((used_buf, used_tex))
    }

    /// Registry-backed resolution of compact 2-word tokens appending directly into `out`
    /// with register-local `bloom` dedup, populating `va_cache` and `tex_cache`.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    #[cfg(test)]
    pub(crate) fn resolve_compact_append(
        &self,
        reg: &ResRegistry,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        toks: &[u64],
        out: &mut Vec<usize>,
        bloom: &mut u64,
    ) -> Option<(bool, bool)> {
        let mut tmp = Vec::new();
        self.resolve_compact_append_with_keys(reg, va_cache, tex_cache, toks, None, &mut tmp, out, bloom)
            .map(|(ub, ut, _)| (ub, ut))
    }

    /// Resolve compact tokens against `reg`, reusing `tmp` (zero per-call heap
    /// allocation) and optionally filling `slot_keys` when every non-zero buffer
    /// VA maps to at most one non-aliasing resource key (returned as `all_single`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resolve_compact_append_with_keys(
        &self,
        reg: &ResRegistry,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        toks: &[u64],
        mut slot_keys: Option<&mut [usize]>,
        tmp: &mut Vec<usize>,
        out: &mut Vec<usize>,
        bloom: &mut u64,
    ) -> Option<(bool, bool, bool)> {
        if !self.valid || toks.len() != self.total_tokens_compact {
            return None;
        }
        if slot_keys.as_ref().is_some_and(|k| k.len() != toks.len()) {
            slot_keys = None;
        }
        let mut used_buf = false;
        let mut used_tex = false;
        let mut all_single = slot_keys.is_some();
        let mut pos = 0usize;
        let bg = reg.buf_gen();
        for &op in &self.ops {
            match op {
                SlotOp::RootVa { .. } => {
                    let va = toks[pos];
                    let mut resolved_key = 0usize;
                    if va != 0 {
                        used_buf = true;
                        if let Some((_, _, key)) = va_cache.lookup(bg, va) {
                            resolved_key = key;
                            if key != 0 {
                                push_unique_bloom(out, bloom, key);
                            }
                        } else {
                            tmp.clear();
                            if !reg.push_buffer_va_cached(va_cache, va, tmp) {
                                return None;
                            }
                            if tmp.len() == 1 {
                                resolved_key = tmp[0];
                            } else {
                                all_single = false;
                            }
                            for &k in tmp.iter() {
                                if k != 0 {
                                    push_unique_bloom(out, bloom, k);
                                }
                            }
                        }
                    }
                    if let Some(keys) = slot_keys.as_deref_mut() {
                        keys[pos] = resolved_key;
                    }
                    pos += 1;
                }
                SlotOp::TableRun { off_len, .. } => {
                    let end_pos = pos + (off_len as usize) * 2;
                    while pos < end_pos {
                        let gpu_va = toks[pos];
                        let tex_id = toks[pos + 1];
                        let mut bk = 0usize;
                        let mut tk = 0usize;
                        if gpu_va != 0 {
                            used_buf = true;
                            if let Some((_, _, key)) = va_cache.lookup(bg, gpu_va) {
                                bk = key;
                                if key != 0 {
                                    push_unique_bloom(out, bloom, key);
                                }
                            } else {
                                tmp.clear();
                                if !reg.push_buffer_va_cached(va_cache, gpu_va, tmp) {
                                    return None;
                                }
                                if tmp.len() == 1 {
                                    bk = tmp[0];
                                } else {
                                    all_single = false;
                                }
                                for &k in tmp.iter() {
                                    if k != 0 {
                                        push_unique_bloom(out, bloom, k);
                                    }
                                }
                            }
                            if tex_id != 0 {
                                used_tex = true;
                                let rk = reg.lookup_texture_id_cached(tex_cache, tex_id)?;
                                tk = rk;
                                if rk != 0 {
                                    push_unique_bloom(out, bloom, rk);
                                }
                            }
                        } else if tex_id != 0 {
                            used_tex = true;
                            let rk = reg.lookup_texture_id_cached(tex_cache, tex_id)?;
                            tk = rk;
                            if rk != 0 {
                                push_unique_bloom(out, bloom, rk);
                            }
                        }
                        if let Some(keys) = slot_keys.as_deref_mut() {
                            keys[pos] = bk;
                            keys[pos + 1] = tk;
                        }
                        pos += 2;
                    }
                }
            }
        }
        Some((used_buf, used_tex, all_single))
    }

    /// Lock-free resolution of full 3-word tokens using per-`CommandList` `BufVaCache`
    /// and `TexIdCache` validated against `(buf_gen, tex_gen)`.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(crate) fn try_resolve_from_tokens_lockfree(
        &self,
        buf_gen: u64,
        tex_gen: u64,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        toks: &[u64],
        out: &mut Vec<usize>,
        mut spans: Option<&mut Vec<SubRange>>,
    ) -> Option<(bool, bool)> {
        out.clear();
        if let Some(sp) = spans.as_deref_mut() {
            sp.clear();
        }
        if !self.valid || toks.len() != self.total_tokens {
            return None;
        }
        let mut used_buf = false;
        let mut used_tex = false;
        let mut bloom = 0u64;
        let mut pos = 0usize;
        for &op in &self.ops {
            match op {
                SlotOp::RootVa { .. } => {
                    let va = toks[pos];
                    pos += 1;
                    if va != 0 {
                        used_buf = true;
                        let (_, end, key) = va_cache.lookup(buf_gen, va)?;
                        push_unique_bloom(out, &mut bloom, key);
                        if let Some(sp) = spans.as_deref_mut() {
                            push_subrange(sp, SubRange { r: key, lo: va, hi: end });
                        }
                    }
                }
                SlotOp::TableRun { off_len, .. } => {
                    let end_pos = pos + (off_len as usize) * 3;
                    while pos < end_pos {
                        let gpu_va = toks[pos];
                        let tex_id = toks[pos + 1];
                        let meta = toks[pos + 2];
                        let meta_lo = meta & 0xffff_ffff;
                        pos += 3;
                        if gpu_va != 0 {
                            used_buf = true;
                            let (start, end, key) = va_cache.lookup(buf_gen, gpu_va)?;
                            push_unique_bloom(out, &mut bloom, key);
                            if let Some(sp) = spans.as_deref_mut() {
                                let hi = if meta_lo == 0 || (end - start) > u32::MAX as u64 {
                                    end
                                } else {
                                    gpu_va.saturating_add(meta_lo).min(end)
                                };
                                push_subrange(sp, SubRange { r: key, lo: gpu_va, hi });
                            }
                            if tex_id != 0 && (meta >> 63) == 0 {
                                used_tex = true;
                                let rk = tex_cache.lookup(tex_gen, tex_id)?;
                                push_unique_bloom(out, &mut bloom, rk);
                                if let Some(sp) = spans.as_deref_mut() {
                                    push_subrange(sp, SubRange::whole(rk));
                                }
                            }
                        } else if tex_id != 0 {
                            used_tex = true;
                            let rk = tex_cache.lookup(tex_gen, tex_id)?;
                            push_unique_bloom(out, &mut bloom, rk);
                            if let Some(sp) = spans.as_deref_mut() {
                                push_subrange(sp, SubRange::whole(rk));
                            }
                        }
                    }
                }
            }
        }
        Some((used_buf, used_tex))
    }

    /// Resolve resource keys (and optional buffer sub-ranges) directly from the exact
    /// full 3-word token slice, populating both `va_cache` and `tex_cache`.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(crate) fn resolve_from_tokens_ex(
        &self,
        reg: &ResRegistry,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        toks: &[u64],
        out: &mut Vec<usize>,
        mut spans: Option<&mut Vec<SubRange>>,
    ) -> Option<(bool, bool)> {
        out.clear();
        if let Some(sp) = spans.as_deref_mut() {
            sp.clear();
        }
        if !self.valid || toks.len() != self.total_tokens {
            return None;
        }
        let mut used_buf = false;
        let mut used_tex = false;
        let mut bloom = 0u64;
        let mut pos = 0usize;
        for &op in &self.ops {
            match op {
                SlotOp::RootVa { .. } => {
                    let va = toks[pos];
                    pos += 1;
                    if va != 0 {
                        used_buf = true;
                        let start_len = out.len();
                        let ok = match spans.as_deref_mut() {
                            Some(sp) => reg.push_buffer_span_cached(va_cache, va, 0, out, sp),
                            None => reg.push_buffer_va_cached(va_cache, va, out),
                        };
                        if !ok {
                            return None;
                        }
                        for &k in &out[start_len..] {
                            bloom |= slot_bloom_bit(k);
                        }
                    }
                }
                SlotOp::TableRun { off_len, .. } => {
                    let end = pos + (off_len as usize) * 3;
                    while pos < end {
                        let gpu_va = toks[pos];
                        let tex_id = toks[pos + 1];
                        let meta = toks[pos + 2];
                        let meta_lo = meta & 0xffff_ffff;
                        pos += 3;
                        if gpu_va != 0 {
                            used_buf = true;
                            let start_len = out.len();
                            let found = match spans.as_deref_mut() {
                                Some(sp) => {
                                    reg.push_buffer_span_cached(va_cache, gpu_va, meta_lo, out, sp)
                                }
                                None => reg.push_buffer_va_cached(va_cache, gpu_va, out),
                            };
                            if !found {
                                return None;
                            }
                            for &k in &out[start_len..] {
                                bloom |= slot_bloom_bit(k);
                            }
                            if tex_id != 0 && (meta >> 63) == 0 {
                                used_tex = true;
                                let rk = reg.lookup_texture_id_cached(tex_cache, tex_id)?;
                                push_unique_bloom(out, &mut bloom, rk);
                                if let Some(sp) = spans.as_deref_mut() {
                                    push_subrange(sp, SubRange::whole(rk));
                                }
                            }
                        } else if tex_id != 0 {
                            used_tex = true;
                            let rk = reg.lookup_texture_id_cached(tex_cache, tex_id)?;
                            push_unique_bloom(out, &mut bloom, rk);
                            if let Some(sp) = spans.as_deref_mut() {
                                push_subrange(sp, SubRange::whole(rk));
                            }
                        }
                    }
                }
            }
        }
        Some((used_buf, used_tex))
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(crate) fn resolve_from_tokens(
        &self,
        reg: &ResRegistry,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        toks: &[u64],
        out: &mut Vec<usize>,
        spans: Option<&mut Vec<SubRange>>,
    ) -> bool {
        self.resolve_from_tokens_ex(reg, va_cache, tex_cache, toks, out, spans).is_some()
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct StageAccessKey {
    heap_indexed_or_unknown: bool,
    unbounded_srv_classes: u8,
    uav_classes: u8,
    read_classes: u8,
    read_slots_none: bool,
    uav_slots: Option<Box<[ComputeBind]>>,
    bounded_read_slots: Box<[ComputeBind]>,
}

/// Intern the exact binding-resolution signature of a stage's [`ComputeAccess`] into
/// a unique ID from [`next_pso_uid`], letting `StageBindCache` stay warm across PSO
/// switches that share identical VS or PS slot-access layouts (and never colliding
/// with per-PSO IDs used for `None` pixel stages).
fn intern_stage_access_uid(acc: &ComputeAccess) -> u64 {
    static INTERNED: OnceLock<Mutex<HashMap<StageAccessKey, u64>>> = OnceLock::new();
    let key = StageAccessKey {
        heap_indexed_or_unknown: acc.heap_indexed_or_unknown,
        unbounded_srv_classes: acc.unbounded_srv_classes,
        uav_classes: acc.uav_classes,
        read_classes: acc.read_classes,
        read_slots_none: acc.read_slots.is_none(),
        uav_slots: acc.uav_slots.as_deref().map(Box::from),
        bounded_read_slots: acc.bounded_read_slots.as_slice().into(),
    };
    let mut map = INTERNED.get_or_init(Default::default).lock().unwrap();
    *map.entry(key).or_insert_with(next_pso_uid)
}

/// Precompiled [`SlotPlan`] bundle for a single shader stage's [`ComputeAccess`].
#[derive(Clone, Default)]
pub(crate) struct StageSlotPlans {
    pub(crate) access_uid: u64,
    pub(crate) uav: SlotPlan,
    pub(crate) read: SlotPlan,
    pub(crate) bounded_read: SlotPlan,
    gfx_uav_params: TrackedRootParams,
    gfx_read_params: TrackedRootParams,
    gfx_both_params: TrackedRootParams,
    #[cfg(test)]
    src_uav: Option<Vec<ComputeBind>>,
    #[cfg(test)]
    src_read: Option<Vec<ComputeBind>>,
    #[cfg(test)]
    src_bounded: Vec<ComputeBind>,
    #[cfg(test)]
    src_flags: (bool, u8, u8, u8),
}

impl StageSlotPlans {
    pub(crate) fn from_access(acc: &ComputeAccess) -> Self {
        let access_uid = intern_stage_access_uid(acc);
        let uav = acc
            .uav_slots
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(SlotPlan::compile)
            .unwrap_or_else(SlotPlan::empty);
        let read = acc
            .read_slots
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(SlotPlan::compile)
            .unwrap_or_else(SlotPlan::empty);
        let bounded_read = if acc.bounded_read_slots.is_empty() {
            SlotPlan::empty()
        } else {
            SlotPlan::compile(&acc.bounded_read_slots)
        };
        let gfx_uav_params = TrackedRootParams::from_plans(Some(&uav), None);
        let gfx_read_params = TrackedRootParams::from_plans(Some(&bounded_read), None);
        let gfx_both_params = TrackedRootParams::from_plans(Some(&uav), Some(&bounded_read));
        Self {
            access_uid,
            uav,
            read,
            bounded_read,
            gfx_uav_params,
            gfx_read_params,
            gfx_both_params,
            #[cfg(test)]
            src_uav: acc.uav_slots.clone(),
            #[cfg(test)]
            src_read: acc.read_slots.clone(),
            #[cfg(test)]
            src_bounded: acc.bounded_read_slots.clone(),
            #[cfg(test)]
            src_flags: (
                acc.heap_indexed_or_unknown,
                acc.unbounded_srv_classes,
                acc.uav_classes,
                acc.read_classes,
            ),
        }
    }

    #[inline(always)]
    pub(crate) fn gfx_tracked_params(
        &self,
        need_uav: bool,
        need_read: bool,
    ) -> &TrackedRootParams {
        match (need_uav, need_read) {
            (true, true) => &self.gfx_both_params,
            (true, false) => &self.gfx_uav_params,
            _ => &self.gfx_read_params,
        }
    }

    #[cfg(test)]
    pub(crate) fn matches_access(&self, acc: &ComputeAccess) -> bool {
        self.src_uav == acc.uav_slots
            && self.src_read == acc.read_slots
            && self.src_bounded == acc.bounded_read_slots
            && self.src_flags
                == (
                    acc.heap_indexed_or_unknown,
                    acc.unbounded_srv_classes,
                    acc.uav_classes,
                    acc.read_classes,
                )
    }
}

/// Zero-overhead borrow of a pipeline's precompiled [`StageSlotPlans`].
/// In `#[cfg(test)]` builds, automatically recompiles if a unit test mutated
/// `pso.access` / `pso.vs_access` / `pso.ps_access` after pipeline construction.
#[cfg(not(test))]
pub(crate) struct PlansRef<'a>(&'a StageSlotPlans);

#[cfg(test)]
pub(crate) struct PlansRef<'a>(std::borrow::Cow<'a, StageSlotPlans>);

impl<'a> PlansRef<'a> {
    #[inline(always)]
    pub(crate) fn resolve(stored: &'a StageSlotPlans, acc: &ComputeAccess) -> Self {
        #[cfg(not(test))]
        {
            let _ = acc;
            Self(stored)
        }
        #[cfg(test)]
        {
            if stored.matches_access(acc) {
                Self(std::borrow::Cow::Borrowed(stored))
            } else {
                Self(std::borrow::Cow::Owned(StageSlotPlans::from_access(acc)))
            }
        }
    }

    #[inline(always)]
    pub(crate) fn resolve_opt(
        stored: Option<&'a StageSlotPlans>,
        acc: Option<&ComputeAccess>,
    ) -> Option<Self> {
        #[cfg(not(test))]
        {
            let _ = acc;
            stored.map(Self)
        }
        #[cfg(test)]
        {
            let acc = acc?;
            match stored {
                Some(s) if s.matches_access(acc) => Some(Self(std::borrow::Cow::Borrowed(s))),
                _ => Some(Self(std::borrow::Cow::Owned(StageSlotPlans::from_access(acc)))),
            }
        }
    }
}

impl std::ops::Deref for PlansRef<'_> {
    type Target = StageSlotPlans;

    #[inline(always)]
    fn deref(&self) -> &StageSlotPlans {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::pipeline::{READS_BUF, READS_TEX};

    #[test]
    fn stage_slot_plans_intern_identical_access_and_separate_variants() {
        let base = ComputeAccess {
            uav_slots: Some(vec![ComputeBind::RootVa { param: 1 }]),
            read_slots: Some(vec![ComputeBind::TableEntry { param: 2, byte_offset: 24 }]),
            bounded_read_slots: vec![ComputeBind::TableEntry { param: 2, byte_offset: 24 }],
            unbounded_srv_classes: 0,
            heap_indexed_or_unknown: false,
            touches_textures: true,
            uav_classes: READS_BUF,
            read_classes: READS_TEX,
            uav_srv_classes: READS_BUF | READS_TEX,
            msc_refined: false,
            msc_exact_classes: 0,
        };
        let p1 = StageSlotPlans::from_access(&base);
        let mut same = base.clone();
        same.touches_textures = false;
        same.msc_refined = true;
        let p2 = StageSlotPlans::from_access(&same);
        assert_ne!(p1.access_uid, 0);
        assert_eq!(p1.access_uid, p2.access_uid);

        let mut diff_unb = base.clone();
        diff_unb.unbounded_srv_classes = READS_BUF;
        assert_ne!(p1.access_uid, StageSlotPlans::from_access(&diff_unb).access_uid);

        let mut diff_read_none = base.clone();
        diff_read_none.read_slots = None;
        assert_ne!(p1.access_uid, StageSlotPlans::from_access(&diff_read_none).access_uid);

        let mut diff_slot = base.clone();
        diff_slot.bounded_read_slots[0] = ComputeBind::TableEntry { param: 2, byte_offset: 48 };
        assert_ne!(p1.access_uid, StageSlotPlans::from_access(&diff_slot).access_uid);

        let mut diff_heap = base.clone();
        diff_heap.heap_indexed_or_unknown = true;
        assert_ne!(p1.access_uid, StageSlotPlans::from_access(&diff_heap).access_uid);

        assert_ne!(p1.access_uid, next_pso_uid());
    }
}
