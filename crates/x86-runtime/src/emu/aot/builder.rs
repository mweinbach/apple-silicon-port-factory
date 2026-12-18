//! Parallel AOT block assembly, multi-bank chunk packing, profile-free offline prewarming
//! (`aot_prewarm_all_mapped`), profile-driven builds (`build_all`), and offline differential
//! verification batch execution (`VerifyAotBatch`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use super::bg::{delete_other_keys, read_tsv};
use super::cfg_discover::{discover_pe_roots, discover_with_threads};
use super::format::{
    cache_file, encode, module_key, profile_file, write_atomic, Image, AOT_BANK_SPAN,
    AOT_STATIC_LSE2_SLAB, BUILD_VBASE, MAX_CODE,
};
use super::runtime::{reach, store_b, try_patch_cond_branch, JitWrite, MAPPED};
use super::{
    aot_closure_depth, cache_dir, fallback_cache_dirs, prewarm_threads, PREWARMING,
};
use crate::emu::exec_mem::{alloc_jit, free_jit, icache_invalidate, jit_writable};
use crate::emu::jit::{self, AotStubOffs, AOT_STUBS_BYTES};
use crate::emu::BlockCache;

/// Virtual block offset from `vbase` used during parallel translation. Every stub sits in
/// `[0, AOT_STUBS_BYTES)` (`4 KiB`) and every block is at most `AOT_MAX_BLOCK_BYTES`
/// (`256 KiB`), so `64 MiB` cleanly separates PC-relative `b`/`bl` branches to shared stubs
/// from intra-block branches while staying well inside ARM64's ±128 MiB branch range.
const PARALLEL_VOFF: usize = 64 << 20;
/// Minimum candidate blocks before spawning parallel worker threads for block translation.
pub(super) const PARALLEL_MIN_BLOCKS: usize = 64;
/// Stack size for parallel prewarm / build worker threads (macOS default is 512 KiB).
pub(super) const PARALLEL_WORKER_STACK: usize = 8 << 20;

/// Reusable per-worker [`BlockCache`] pool for parallel offline prewarming / builds.
/// Each [`BlockCache`] reserves ~74 MiB of lazily-committed virtual memory; reusing one
/// pool across BFS levels, translation, and all mapped modules avoids repeated `mmap`/
/// `munmap` TLB shootdowns while giving every worker exclusive `&mut BlockCache` ownership.
pub(super) struct WorkerCaches {
    caches: Vec<Box<BlockCache>>,
    pub(super) text: Vec<(usize, usize)>,
    pub(super) ram: Option<(usize, usize)>,
}

impl WorkerCaches {
    pub(super) fn new() -> Self {
        Self { caches: Vec::new(), text: Vec::new(), ram: None }
    }
    pub(super) fn get_one(&mut self) -> *mut BlockCache {
        if self.caches.is_empty() {
            self.caches.push(Box::new(BlockCache::new()));
        }
        &mut *self.caches[0]
    }
    pub(super) fn ensure(&mut self, n: usize) -> &mut [Box<BlockCache>] {
        while self.caches.len() < n {
            self.caches.push(Box::new(BlockCache::new()));
        }
        &mut self.caches[..n]
    }
}

/// Rebase a block's PC-relative instructions when placing its hot main path `[0, main)` at
/// `hot_off` and its cold out-of-line tail `[main, words.len())` at `cold_off` inside stub
/// bank `target_bank_off` (translated originally as a single contiguous block at `from_off`
/// targeting stubs at `from_bank_off`). Only instruction words in `[0, b.cold_code_end)` are
/// scanned; literal-pool data words are untouched.
pub(super) fn split_and_rebase_block(
    b: &mut jit::AotBlock,
    from_off: usize,
    from_bank_off: usize,
    hot_off: usize,
    cold_off: usize,
    target_bank_off: usize,
    offs: &AotStubOffs,
) {
    let from_rel_word = ((from_off - from_bank_off) / 4) as i64;
    let hot_word = (hot_off / 4) as i64;
    let cold_word = (cold_off / 4) as i64;
    let target_bank_word = (target_bank_off / 4) as i64;
    let main = b.main as usize;
    let delta = cold_word - (hot_word + main as i64);
    let stubs_words = (AOT_STUBS_BYTES / 4) as i64;
    let scan_end = (b.cold_code_end as usize).min(b.words.len());
    if from_off - from_bank_off == hot_off - target_bank_off && delta == 0 {
        return;
    }
    for i in 0..scan_end {
        let w = b.words[i];
        let in_hot = i < main;
        if (w & 0x7C00_0000) == 0x1400_0000 {
            // ARM64 B or BL <imm26>.
            let imm26 = ((((w & 0x03FF_FFFF) as i32) << 6) >> 6) as i64;
            let local_t = i as i64 + imm26;
            let stub_t = from_rel_word + local_t;
            if (0..stubs_words).contains(&stub_t)
                && offs.iter().any(|&st| st != u32::MAX && st as i64 == stub_t)
            {
                let new_pc = if in_hot {
                    hot_word + i as i64
                } else {
                    cold_word + (i - main) as i64
                };
                let new_off = (target_bank_word + stub_t) - new_pc;
                debug_assert!(
                    (-(1i64 << 25)..(1i64 << 25)).contains(&new_off),
                    "imm26 stub branch overflow {new_off}"
                );
                b.words[i] = (w & 0xFC00_0000) | ((new_off as u32) & 0x03FF_FFFF);
            } else if delta != 0 {
                if in_hot && local_t >= main as i64 {
                    let new_off = imm26 + delta;
                    b.words[i] = (w & 0xFC00_0000) | ((new_off as u32) & 0x03FF_FFFF);
                } else if !in_hot && local_t < main as i64 {
                    let new_off = imm26 - delta;
                    b.words[i] = (w & 0xFC00_0000) | ((new_off as u32) & 0x03FF_FFFF);
                }
            }
        } else if delta != 0
            && ((w & 0xFF00_0010) == 0x5400_0000
                || (w & 0x7E00_0000) == 0x3400_0000
                || (w & 0xFF00_0000) == 0x5800_0000
                || (w & 0xFF00_0000) == 0x9C00_0000)
        {
            // ARM64 B.cond / CBZ / CBNZ / LDR Xt,lit / LDR Qt,lit (<imm19> in bits 23..5).
            let imm19 = ((((w >> 5) & 0x7_FFFF) as i32) << 13) >> 13;
            let local_t = i as i64 + imm19 as i64;
            let new_off = if in_hot && local_t >= main as i64 {
                Some(imm19 as i64 + delta)
            } else if !in_hot && local_t < main as i64 {
                Some(imm19 as i64 - delta)
            } else {
                None
            };
            if let Some(off) = new_off {
                debug_assert!((-(1i64 << 18)..(1i64 << 18)).contains(&off), "imm19 overflow {off}");
                b.words[i] = (w & 0xFF00_001F) | (((off as u32) & 0x7_FFFF) << 5);
            }
        } else if delta != 0 && (w & 0x7E00_0000) == 0x3600_0000 {
            // ARM64 TBZ / TBNZ (<imm14> in bits 18..5, ±32 KiB).
            let imm14 = ((((w >> 5) & 0x3FFF) as i32) << 18) >> 18;
            let local_t = i as i64 + imm14 as i64;
            let new_off = if in_hot && local_t >= main as i64 {
                Some(imm14 as i64 + delta)
            } else if !in_hot && local_t < main as i64 {
                Some(imm14 as i64 - delta)
            } else {
                None
            };
            if let Some(off) = new_off {
                debug_assert!((-(1i64 << 13)..(1i64 << 13)).contains(&off), "imm14 overflow {off}");
                b.words[i] = (w & 0xFFF8_001F) | (((off as u32) & 0x3FFF) << 5);
            }
        }
    }
}

/// Chunked multi-bank hot/cold assembler shared by [`build_image`] and
/// [`build_image_with_threads`] so single-threaded and multi-threaded AOT builds produce
/// bit-for-bit identical images across arbitrarily large binaries.
struct ChunkAssembler {
    pending: Vec<(u64, usize, jit::AotBlock)>,
    hot_w: usize,
    cold_w: usize,
    cur_bank_off: usize,
    bank_span: usize,
    max_code: usize,
}

impl ChunkAssembler {
    fn with_limits(bank_span: usize, max_code: usize) -> Self {
        Self {
            pending: Vec::new(),
            hot_w: 0,
            cold_w: 0,
            cur_bank_off: 0,
            bank_span,
            max_code,
        }
    }

    fn push(
        &mut self,
        img: &mut Image,
        offs: &AotStubOffs,
        ip: u64,
        from_off: usize,
        b: jit::AotBlock,
    ) -> bool {
        const MAX_CHUNK_HOT: usize = 3072; // 12 KiB of dense hot code per chunk
        const MAX_CHUNK_SPAN: usize = 7000; // < 8192 words (±32 KiB tbz/tbnz limit)
        let main = b.main as usize;
        let cold = (b.words.len() - main) + 3;
        if !self.pending.is_empty()
            && (self.hot_w + main > MAX_CHUNK_HOT
                || self.hot_w + self.cold_w + main + cold > MAX_CHUNK_SPAN)
        {
            self.flush(img, offs);
        }
        // Worst-case bytes added by the pending chunk + this block + 16B chunk trailing pad.
        let est_after =
            AOT_STUBS_BYTES + img.code_bytes() + (self.hot_w + self.cold_w + main + cold + 3) * 4;
        if est_after > self.cur_bank_off + self.bank_span {
            self.flush(img, offs);
            let after_flush = AOT_STUBS_BYTES + img.code_bytes();
            let block_bytes = (main + cold + 3) * 4;
            // Only open a new bank if the current bank actually contains code (prevents empty banks).
            if after_flush > self.cur_bank_off + AOT_STUBS_BYTES {
                let slab_bytes = if jit::static_got_enabled()
                    && jit::lse2_trap_enabled()
                    && self.bank_span >= 4 * (1 << 20)
                {
                    AOT_STATIC_LSE2_SLAB
                } else {
                    0
                };
                if after_flush + AOT_STUBS_BYTES + slab_bytes + block_bytes > self.max_code {
                    log::warn!(
                        "emu aot: code limit ({} MiB) reached at {ip:#x}; remaining blocks left to the JIT",
                        self.max_code >> 20
                    );
                    return false;
                }
                self.cur_bank_off = img.start_new_bank(slab_bytes);
            }
        }
        let est_after =
            AOT_STUBS_BYTES + img.code_bytes() + (self.hot_w + self.cold_w + main + cold + 3) * 4;
        if est_after > self.max_code {
            self.flush(img, offs);
            log::warn!(
                "emu aot: code limit ({} MiB) reached at {ip:#x}; remaining blocks left to the JIT",
                self.max_code >> 20
            );
            return false;
        }
        self.hot_w += main;
        self.cold_w += cold;
        img.opt.add(b.opt);
        self.pending.push((ip, from_off, b));
        true
    }

    fn flush(&mut self, img: &mut Image, offs: &AotStubOffs) {
        if !self.pending.is_empty() {
            let chunk = core::mem::take(&mut self.pending);
            img.push_chunk(chunk, offs, self.cur_bank_off);
            self.hot_w = 0;
            self.cold_w = 0;
        }
    }
}

/// Translate `ips` (sorted, deduplicated) in AOT emission mode into an image laid out for a
/// region at `vbase`. Blocks the translator rejects are skipped (the JIT handles them).
#[cfg_attr(not(test), allow(dead_code))]
pub(super) unsafe fn build_image(bc: *mut BlockCache, ips: &[u64], vbase: usize) -> Option<Image> {
    unsafe { build_image_with_limits(bc, ips, vbase, AOT_BANK_SPAN, MAX_CODE, &[], None) }
}

pub(super) unsafe fn build_image_with_limits(
    bc: *mut BlockCache,
    ips: &[u64],
    vbase: usize,
    bank_span: usize,
    max_code: usize,
    text: &[(usize, usize)],
    ram: Option<(usize, usize)>,
) -> Option<Image> {
    let mut stub_buf = vec![0u32; AOT_STUBS_BYTES / 4];
    let offs = jit::aot_emit_stubs(stub_buf.as_mut_ptr(), vbase)?;
    let mut img = Image { stubs: offs, ..Image::default() };
    let mut asm = ChunkAssembler::with_limits(bank_span, max_code);
    let mut scratch = Vec::new();
    let mut tr_scratch = jit::TrScratch::new();
    tr_scratch.aot_text.extend_from_slice(text);
    tr_scratch.aot_ram = ram;
    for &ip in ips {
        if let Some(b) = jit::aot_translate(
            bc,
            ip,
            vbase + PARALLEL_VOFF,
            vbase,
            &offs,
            &mut scratch,
            &mut tr_scratch,
        ) {
            if !asm.push(&mut img, &offs, ip, PARALLEL_VOFF, b) {
                break;
            }
        }
    }
    asm.flush(&mut img, &offs);
    Some(img)
}

#[cfg(test)]
pub(in crate::emu) unsafe fn build_image_for_test(bc: *mut BlockCache, ips: &[u64]) -> Option<Image> {
    build_image(bc, ips, BUILD_VBASE)
}

#[cfg(test)]
pub(in crate::emu) unsafe fn build_image_for_test_with_limits(
    bc: *mut BlockCache,
    ips: &[u64],
    bank_span: usize,
    max_code: usize,
) -> Option<Image> {
    build_image_with_limits(bc, ips, BUILD_VBASE, bank_span, max_code, &[], None)
}

/// Translate `ips` (sorted, deduplicated) in AOT emission mode using up to `threads` worker
/// threads, assembling blocks in exact `ips` order so output is bit-for-bit identical to
/// [`build_image`] regardless of thread count.
///
/// Workers never touch executable pages: each worker exclusively borrows a [`BlockCache`]
/// from `pool` and a private heap scratch buffer, translates chunks at [`PARALLEL_VOFF`],
/// and the main thread rebases stub branches to each block's deterministic stub bank via
/// [`split_and_rebase_block`].
pub(super) unsafe fn build_image_with_threads(
    pool: &mut WorkerCaches,
    ips: &[u64],
    vbase: usize,
    threads: usize,
) -> Option<Image> {
    build_image_with_threads_and_limits_qos(pool, ips, vbase, threads, AOT_BANK_SPAN, MAX_CODE, None)
}

/// Parallel block translation with optional macOS/iOS worker-thread QoS class
/// (`QOS_CLASS_UTILITY` / `QOS_CLASS_BACKGROUND`) applied inside every spawned worker.
pub(super) unsafe fn build_image_with_threads_qos(
    pool: &mut WorkerCaches,
    ips: &[u64],
    vbase: usize,
    threads: usize,
    worker_qos: Option<u32>,
) -> Option<Image> {
    build_image_with_threads_and_limits_qos(
        pool,
        ips,
        vbase,
        threads,
        AOT_BANK_SPAN,
        MAX_CODE,
        worker_qos,
    )
}

#[cfg(test)]
pub(super) unsafe fn build_image_with_threads_and_limits(
    pool: &mut WorkerCaches,
    ips: &[u64],
    vbase: usize,
    threads: usize,
    bank_span: usize,
    max_code: usize,
) -> Option<Image> {
    build_image_with_threads_and_limits_qos(pool, ips, vbase, threads, bank_span, max_code, None)
}

pub(super) unsafe fn build_image_with_threads_and_limits_qos(
    pool: &mut WorkerCaches,
    ips: &[u64],
    vbase: usize,
    threads: usize,
    bank_span: usize,
    max_code: usize,
    worker_qos: Option<u32>,
) -> Option<Image> {
    // SAFETY: forward the same mapped IPs and exclusive pool to the common builder.
    unsafe {
        build_image_with_threads_pcmap(
            pool, ips, vbase, bank_span, max_code, threads, worker_qos, false,
        )
    }.map(|(img, _)| img)
}

/// Translate `ips` into an AOT image and optionally collect per-block native PC
/// spans (`PORT_AOT_PCMAP=1`). The ordinary path allocates no span storage.
pub(super) unsafe fn build_image_with_threads_pcmap(
    pool: &mut WorkerCaches,
    ips: &[u64],
    vbase: usize,
    bank_span: usize,
    max_code: usize,
    threads: usize,
    worker_qos: Option<u32>,
    emit_spans: bool,
) -> Option<(Image, Vec<(u64, u32, u32, u32, Vec<jit::NativeInsnSpan>)>)> {
    let workers = threads.clamp(1, ips.len().max(1));
    if workers == 1 && !emit_spans {
        // SAFETY: the worker cache belongs exclusively to this single-threaded build.
        return unsafe {
            build_image_with_limits(pool.get_one(), ips, vbase, bank_span, max_code, &pool.text, pool.ram)
        }.map(|img| (img, Vec::new()));
    }
    let mut stub_buf = vec![0u32; AOT_STUBS_BYTES / 4];
    let offs = jit::aot_emit_stubs(stub_buf.as_mut_ptr(), vbase)?;
    // Resolve codegen inputs before spawning workers.
    let _ = jit::aot_knob_bits();
    let mut img = Image { stubs: offs, ..Image::default() };
    let mut asm = ChunkAssembler::with_limits(bank_span, max_code);
    let mut all_spans = Vec::with_capacity(if emit_spans { ips.len() } else { 0 });
    let mut append = |ip, b: jit::AotBlock, spans| {
        let main_b = b.main * 4;
        let total_b = (b.words.len() as u32) * 4;
        let guest = b.guest;
        if !asm.push(&mut img, &offs, ip, PARALLEL_VOFF, b) {
            return false;
        }
        if emit_spans {
            all_spans.push((ip, main_b, total_b, guest, spans));
        }
        true
    };
    if workers == 1 {
        let bcp = pool.get_one();
        let mut scratch = Vec::new();
        let mut tr_scratch = jit::TrScratch::new();
        tr_scratch.aot_text.clone_from(&pool.text);
        tr_scratch.aot_ram = pool.ram;
        for &ip in ips {
            if let Some((b, spans)) = jit::aot_translate_with_spans(
                bcp, ip, vbase + PARALLEL_VOFF, vbase, &offs, &mut scratch, &mut tr_scratch,
            ) {
                if !append(ip, b, spans) {
                    break;
                }
            }
        }
    } else {
        // Publish worker IDs in input order while claiming work. Each worker
        // then translates independently, with at most two queued batches and
        // one in flight. A slow earlier batch bounds *all* queues, including
        // its own. The consumer never needs a module-sized reorder buffer.
        let chunk_len = (ips.len() / (workers * 8)).clamp(1, 256);
        let jobs = std::sync::Mutex::new(ips.chunks(chunk_len));
        let text = pool.text.clone();
        let ram = pool.ram;
        let worker_bcs = pool.ensure(workers);
        std::thread::scope(|scope| {
            let (announce, sequence) = std::sync::mpsc::channel();
            let mut queues = Vec::with_capacity(workers);
            for (wi, local_bc) in worker_bcs.iter_mut().enumerate() {
                let text = &text;
                let jobs = &jobs;
                let announce = announce.clone();
                let (tx, rx) = std::sync::mpsc::sync_channel(2);
                queues.push(rx);
                #[cfg(test)]
                let knobs = jit::test_knobs();
                std::thread::Builder::new()
                    .name(format!("port-aot-w{wi}"))
                    .stack_size(PARALLEL_WORKER_STACK)
                    .spawn_scoped(scope, move || {
                        #[cfg(test)]
                        jit::test_set_knobs(knobs);
                        if let Some(q) = worker_qos {
                            super::set_qos(q);
                        }
                        let bcp: *mut BlockCache = &mut **local_bc;
                        let mut scratch = Vec::with_capacity(jit::AOT_MAX_BLOCK_BYTES / 4);
                        let mut tr_scratch = jit::TrScratch::new();
                        tr_scratch.aot_text.clone_from(text);
                        tr_scratch.aot_ram = ram;
                        loop {
                            let slice = {
                                let mut pending = jobs.lock().unwrap();
                                let Some(slice) = pending.next() else { break };
                                // This channel never blocks. A closed receiver
                                // means the assembler reached its code limit.
                                if announce.send(wi).is_err() {
                                    break;
                                }
                                slice
                            };
                            let mut out = Vec::with_capacity(slice.len());
                            for &ip in slice {
                                // SAFETY: each scoped worker owns one cache and scratch pair.
                                // The caller keeps the guest mapping alive through the join.
                                let block = unsafe {
                                    if emit_spans {
                                        jit::aot_translate_with_spans(
                                            bcp, ip, vbase + PARALLEL_VOFF, vbase,
                                            &offs, &mut scratch, &mut tr_scratch,
                                        )
                                    } else {
                                        jit::aot_translate(
                                            bcp, ip, vbase + PARALLEL_VOFF, vbase,
                                            &offs, &mut scratch, &mut tr_scratch,
                                        ).map(|b| (b, Vec::new()))
                                    }
                                };
                                if let Some((b, spans)) = block {
                                    out.push((ip, b, spans));
                                }
                            }
                            // Also send empty batches. Each announcement must
                            // have exactly one corresponding result.
                            if tx.send(out).is_err() {
                                break;
                            }
                        }
                    })
                    .expect("spawn parallel AOT worker");
            }
            drop(announce);
            'assemble: for wi in sequence {
                let blocks = queues[wi].recv().expect("AOT worker dropped an announced batch");
                for (ip, b, spans) in blocks {
                    if !append(ip, b, spans) {
                        break 'assemble;
                    }
                }
            }
            // Dropping the queues *inside* the scope unblocks senders on
            // early exit, before scoped threads are joined (also on unwind).
        });
    }
    asm.flush(&mut img, &offs);
    Some((img, all_spans))
}

/// Unified root set for any AOT builder (offline prewarm, `PORT_AOT_BUILD`, and live
/// `bg_build`): always takes the union of static PE roots, runtime-replayed callback roots,
/// and recorded JIT/interpreter miss profile RVAs so background/profile builds never clobber
/// a full static `.aot` image with a partial profile-only cache.
pub(super) struct ModuleRoots {
    pub(super) roots: Vec<u32>,
    pub(super) static_count: usize,
    pub(super) replayed: Vec<super::callbacks::CallbackRoot>,
    pub(super) prof_count: usize,
}

pub(super) unsafe fn collect_module_roots(
    name: &str,
    base: usize,
    size: usize,
    image_hash: &[u64; 2],
    max_roots: usize,
) -> ModuleRoots {
    let mut roots = discover_pe_roots(base, size, 0);
    let static_count = roots.len();
    let replayed = super::callbacks::load_replayed_callback_roots(name, base, size);
    let prof_rvas = read_profile(name, image_hash);
    let prof_count = prof_rvas.len();
    if !replayed.is_empty() || !prof_rvas.is_empty() {
        let text = super::format::exec_sections(base, size);
        roots.extend(replayed.iter().map(|c| c.rva));
        for rva in prof_rvas {
            let ip = base as u64 + rva as u64;
            if (rva as usize) < size
                && text.iter().any(|&(s, e)| (s as u64..e as u64).contains(&ip))
            {
                roots.push(rva);
            }
        }
        roots.sort_unstable();
        roots.dedup();
    }
    if max_roots > 0 && roots.len() > max_roots {
        roots.truncate(max_roots);
    }
    ModuleRoots {
        roots,
        static_count,
        replayed,
        prof_count,
    }
}

/// Outcome of profile-free offline `.aot` block-cache precompilation for one mapped PE module.
#[derive(Debug, Clone)]
pub struct AotPrewarmReport {
    pub module: String,
    pub roots: usize,
    pub blocks: usize,
    pub code_bytes: usize,
    pub cache_path: Option<PathBuf>,
    pub skipped_reason: Option<String>,
}

/// Profile-free offline `.aot` block-cache precompiler for every mapped PE module registered
/// via [`super::module_mapped`]. Discovers function roots directly from each mapped PE image
/// (`.pdata` `RUNTIME_FUNCTION` entries, `AddressOfEntryPoint`, and Export Directory code
/// RVAs), expands each root with the static CFG closure (`PORT_AOT_CLOSURE` /
/// `AW2_DLL_AOT_CLOSURE`, default 128), translates via `jit`'s AOT emitter, and writes the
/// standard `<cache>/<module>-<key>.aot` file loaded by [`super::activate`].
pub fn aot_prewarm_all_mapped(max_roots_per_module: usize) -> Vec<AotPrewarmReport> {
    struct PrewarmGuard(bool);
    impl Drop for PrewarmGuard {
        fn drop(&mut self) {
            PREWARMING.store(self.0, Ordering::Release);
        }
    }
    let _guard = PrewarmGuard(PREWARMING.swap(true, Ordering::AcqRel));

    let mapped: Vec<_> = match MAPPED.lock() {
        Ok(v) => v.iter().map(|m| (m.name.clone(), m.base, m.size, m.fingerprint)).collect(),
        Err(_) => return Vec::new(),
    };
    if mapped.is_empty() {
        return Vec::new();
    }

    let depth = aot_closure_depth();
    let threads = prewarm_threads();
    let mut pool = WorkerCaches::new();
    let mut reports = Vec::with_capacity(mapped.len());

    let report_replay = super::env_u32_any(&["PORT_AOT_REPLAY_REPORT"], 0) != 0;
    for (name, base, size, fingerprint) in mapped {
        if let Err(reason) = unsafe { super::format::validate_mapped_pe32_plus(base, size) } {
            log::warn!("emu aot: prewarm {name}: skipping non-PE32+ module ({reason})");
            reports.push(AotPrewarmReport {
                module: name,
                roots: 0,
                blocks: 0,
                code_bytes: 0,
                cache_path: None,
                skipped_reason: Some(reason),
            });
            continue;
        }
        if crate::exe::aw2_registry_active() && base == crate::exe::base() {
            log::info!(
                "emu aot: prewarm {name}: skipped (native replacement registry active for exe)"
            );
            reports.push(AotPrewarmReport {
                module: name,
                roots: 0,
                blocks: 0,
                code_bytes: 0,
                cache_path: None,
                skipped_reason: Some("native replacement registry active for exe".into()),
            });
            continue;
        }

        let key = unsafe { module_key(base, size) };
        let mr = unsafe { collect_module_roots(&name, base, size, &key.image_hash, max_roots_per_module) };
        let roots = mr.roots;
        let replayed_count = mr.replayed.len();
        let prof_count = mr.prof_count;
        if roots.is_empty() {
            log::info!("emu aot: prewarm {name}: no executable code roots found; skipped");
            reports.push(AotPrewarmReport {
                module: name,
                roots: 0,
                blocks: 0,
                code_bytes: 0,
                cache_path: None,
                skipped_reason: Some("no executable code roots found in PE".into()),
            });
            continue;
        }
        if replayed_count > 0 || prof_count > 0 {
            log::info!(
                "emu aot: prewarm {name}: merged {replayed_count} runtime-replayed callback root(s) and {prof_count} profiled block root(s)"
            );
        }

        let t0 = std::time::Instant::now();
        let (ips, cl) =
            unsafe { discover_with_threads(&mut pool, base, size, &roots, depth, threads) };
        if ips.is_empty() {
            reports.push(AotPrewarmReport {
                module: name,
                roots: roots.len(),
                blocks: 0,
                code_bytes: 0,
                cache_path: None,
                skipped_reason: Some("no translatable blocks discovered".into()),
            });
            continue;
        }
        let build_threads = if ips.len() >= PARALLEL_MIN_BLOCKS { threads } else { 1 };
        let emit_pcmap = super::pc_map::should_emit_pcmap();
        let Some((img, block_spans)) = (unsafe {
            build_image_with_threads_pcmap(
                &mut pool,
                &ips,
                BUILD_VBASE,
                AOT_BANK_SPAN,
                MAX_CODE,
                build_threads,
                None,
                emit_pcmap,
            )
        }) else {
            log::error!("emu aot: prewarm {name}: shared stubs don't fit; not built");
            reports.push(AotPrewarmReport {
                module: name,
                roots: roots.len(),
                blocks: 0,
                code_bytes: 0,
                cache_path: None,
                skipped_reason: Some("shared stubs did not fit".into()),
            });
            continue;
        };
        if img.blocks.is_empty() {
            reports.push(AotPrewarmReport {
                module: name,
                roots: roots.len(),
                blocks: 0,
                code_bytes: 0,
                cache_path: None,
                skipped_reason: Some("0 blocks translated".into()),
            });
            continue;
        }
        if jit::aot_opt_enabled() {
            log::info!(
                "emu aot: prewarm {name}: {} regions, {} joined edges, {} constants folded, {} dead operations removed, {} branches resolved, {} additional adjacent targets, {} conditional joins",
                img.opt.regions, img.opt.joins, img.opt.folded, img.opt.removed, img.opt.branches,
                img.scheduled_edges, img.opt.decisions,
            );
        }
        let path = cache_file(&name, &key);
        match write_atomic(&path, &encode(&name, &key, &img, 0)) {
            Ok(()) => {
                let evicted = delete_other_keys(&cache_dir(), &name, &path);
                if report_replay && replayed_count != 0 {
                    if let Some(fp) = fingerprint {
                        // The caller can compare the complete typed input set to
                        // actual entry points, even after discovery or code limits.
                        let out = cache_dir().join("replayed");
                        if let Err(e) = super::callbacks::write_replay_report(
                            &out, &name, &fp, base, &mr.replayed, &img,
                        ) {
                            log::warn!("emu aot: prewarm {name}: replay report failed: {e}");
                        }
                    }
                }
                if emit_pcmap && !block_spans.is_empty() {
                    match super::pc_map::write_pcmap_sidecar(&cache_dir(), &name, &key, block_spans)
                    {
                        Ok(pm_path) => log::info!(
                            "emu aot: prewarm {name}: wrote opt-in PC map sidecar -> {}",
                            pm_path.display()
                        ),
                        Err(e) => log::warn!(
                            "emu aot: prewarm {name}: failed writing opt-in PC map sidecar: {e}"
                        ),
                    }
                }
                log::info!(
                    "emu aot: prewarm {name}: built {} blocks ({} roots, {} candidates; closure depth {depth}: {} jump tables / {} targets, {} leaf callees, {} lea leaves, {} cross-function successors skipped, .pdata {} functions, {} chained fragments merged, {} broken; {} bank(s), {build_threads} thread(s)), {} KiB code, {} links, {} relocs, {} assumptions in {:.2}s -> {} ({evicted} cache(s) of other keys removed)",
                    img.blocks.len(),
                    roots.len(),
                    ips.len(),
                    cl.jt_tables,
                    cl.jt_targets,
                    cl.leaf_callees,
                    cl.lea_leaves,
                    cl.cross,
                    cl.functions,
                    cl.chained,
                    cl.broken,
                    img.stub_banks().len(),
                    img.code_bytes() >> 10,
                    img.links.len(),
                    img.relocs.len(),
                    img.assume.len(),
                    t0.elapsed().as_secs_f64(),
                    path.display(),
                );
                reports.push(AotPrewarmReport {
                    module: name,
                    roots: roots.len(),
                    blocks: img.blocks.len(),
                    code_bytes: img.code_bytes(),
                    cache_path: Some(path),
                    skipped_reason: None,
                });
            }
            Err(e) => {
                log::error!("emu aot: prewarm {name}: writing {}: {e}", path.display());
                reports.push(AotPrewarmReport {
                    module: name,
                    roots: roots.len(),
                    blocks: img.blocks.len(),
                    code_bytes: img.code_bytes(),
                    cache_path: None,
                    skipped_reason: Some(format!("write failed: {e}")),
                });
            }
        }
    }

    reports
}

/// Profile RVAs of a module (most frequent first), or empty.
pub(super) fn read_profile(name: &str, image_hash: &[u64; 2]) -> Vec<u32> {
    let mut map = read_tsv(&profile_file(name, image_hash));
    if map.is_empty() {
        for fb_dir in fallback_cache_dirs() {
            let fb = fb_dir
                .join("profile")
                .join(format!("{name}-{:016x}.tsv", image_hash[0]));
            let candidate = read_tsv(&fb);
            if !candidate.is_empty() {
                map = candidate;
                break;
            }
        }
    }
    let mut v: Vec<(u32, u64)> = map.into_iter().collect();
    v.sort_unstable_by_key(|&(rva, n)| (core::cmp::Reverse(n), rva));
    v.into_iter().map(|(rva, _)| rva).collect()
}

/// Build the caches of the selected pending modules (`PORT_AOT_BUILD` / `AW2_DLL_AOT_BUILD`).
pub(super) unsafe fn build_all(pending: &[(String, usize, usize)], sel: &[String]) {
    let depth = aot_closure_depth();
    let threads = prewarm_threads();
    let mut pool = WorkerCaches::new();
    for (name, base, size) in pending {
        if !sel.is_empty() && !sel.iter().any(|s| name.contains(s.as_str())) {
            continue;
        }
        let (base, size) = (*base, *size);
        let key = module_key(base, size);
        let mr = collect_module_roots(name, base, size, &key.image_hash, 0);
        if mr.roots.is_empty() {
            log::info!(
                "emu aot: {name}: no static or profiled roots ({}); skipped",
                profile_file(name, &key.image_hash).display()
            );
            continue;
        }
        let t0 = std::time::Instant::now();
        let (ips, cl) = discover_with_threads(&mut pool, base, size, &mr.roots, depth, threads);
        let build_threads = if ips.len() >= PARALLEL_MIN_BLOCKS { threads } else { 1 };
        let Some(img) = build_image_with_threads(&mut pool, &ips, BUILD_VBASE, build_threads) else {
            log::error!("emu aot: {name}: shared stubs don't fit; not built");
            continue;
        };
        let path = cache_file(name, &key);
        match write_atomic(&path, &encode(name, &key, &img, 0)) {
            Ok(()) => log::info!(
                "emu aot: {name}: built {} blocks ({} roots: {} static, {} callbacks, {} profiled; {} candidates; closure depth {depth}: {} jump tables / {} targets, {} leaf callees, {} lea leaves, {} cross-function successors skipped, .pdata {} functions, {} chained fragments merged, {} broken; {} bank(s), {build_threads} thread(s)), {} KiB code, {} links, {} relocs, {} assumptions in {:.2}s -> {} ({} cache(s) of other keys removed)",
                img.blocks.len(),
                mr.roots.len(),
                mr.static_count,
                mr.replayed.len(),
                mr.prof_count,
                ips.len(),
                cl.jt_tables,
                cl.jt_targets,
                cl.leaf_callees,
                cl.lea_leaves,
                cl.cross,
                cl.functions,
                cl.chained,
                cl.broken,
                img.stub_banks().len(),
                img.code_bytes() >> 10,
                img.links.len(),
                img.relocs.len(),
                img.assume.len(),
                t0.elapsed().as_secs_f64(),
                path.display(),
                delete_other_keys(&cache_dir(), name, &path)
            ),
            Err(e) => log::error!("emu aot: {name}: writing {}: {e}", path.display()),
        }
    }
}

/// Self-contained in-memory AOT region for offline differential verification of real PE blocks
/// (exercises `build_image_with_threads`, `ChunkAssembler`, `split_and_rebase_block`,
/// `aot_emit_stubs`, and intra-batch `link_pass` including fallthrough-`nop` and `cond_patch`).
pub(in crate::emu) struct VerifyAotBatch {
    region: usize,
    region_len: usize,
    bank_shifts: Vec<usize>,
    img: Image,
    /// `ip -> (bank_enter_stub, block_code_addr, block_idx)`
    blocks: HashMap<u64, (usize, usize, usize)>,
}

impl VerifyAotBatch {
    #[cfg(test)]
    pub(in crate::emu) unsafe fn build(ips: &[u64], threads: usize) -> Option<Self> {
        Self::build_for_text(ips, threads, &[])
    }

    pub(in crate::emu) unsafe fn build_for_text(
        ips: &[u64], threads: usize, text: &[(usize, usize)],
    ) -> Option<Self> {
        unsafe { Self::build_for_ranges(ips, threads, text, None) }
    }

    pub(in crate::emu) unsafe fn build_for_ranges(
        ips: &[u64], threads: usize, text: &[(usize, usize)], ram: Option<(usize, usize)>,
    ) -> Option<Self> {
        if ips.is_empty() || !jit_writable() {
            return None;
        }
        let mut sorted = ips.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut pool = WorkerCaches::new();
        pool.text.extend_from_slice(text);
        pool.ram = ram;
        let build_threads = if sorted.len() >= PARALLEL_MIN_BLOCKS {
            threads.max(1)
        } else {
            1
        };
        if !text.is_empty() {
            for cache in pool.ensure(build_threads.min(sorted.len())) {
                cache.verify_text = Some(text.into());
            }
        }
        let img = build_image_with_threads(&mut pool, &sorted, BUILD_VBASE, build_threads)?;
        let banks_snap: Vec<(usize, usize)> = img
            .stub_banks()
            .iter()
            .enumerate()
            .map(|(bi, &bo)| (bo as usize, img.bank_end(bi)))
            .collect();
        let nbanks = banks_snap.len();
        let mut bank_shifts = Vec::with_capacity(nbanks);
        let mut bank_rt_offs = Vec::with_capacity(nbanks);
        let mut cursor = 0usize;
        for &(bo, b_end) in &banks_snap {
            cursor = (cursor + 15) & !15;
            bank_rt_offs.push(cursor);
            bank_shifts.push(cursor - bo);
            cursor += b_end - bo;
        }
        let len = (cursor + 0x3FFF) & !0x3FFF;
        let region = alloc_jit(len)? as usize;
        {
            let _w = JitWrite::new();
            for bi in 0..nbanks {
                let rt_base = region + bank_rt_offs[bi];
                if jit::aot_emit_stubs(rt_base as *mut u32, rt_base) != Some(img.stubs) {
                    drop(_w);
                    free_jit(region as *mut u8, len);
                    return None;
                }
                let code_start_off = banks_snap[bi].0 + AOT_STUBS_BYTES;
                let code_end_off = banks_snap[bi].1;
                if code_end_off > code_start_off {
                    let word_lo = (code_start_off - AOT_STUBS_BYTES) / 4;
                    let word_len = (code_end_off - code_start_off) / 4;
                    core::ptr::copy_nonoverlapping(
                        img.code.as_ptr().add(word_lo),
                        (rt_base + AOT_STUBS_BYTES) as *mut u32,
                        word_len,
                    );
                }
            }
        }
        icache_invalidate(region as *mut u8, len);
        let mut blocks = HashMap::with_capacity(img.blocks.len());
        for (bi, b) in img.blocks.iter().enumerate() {
            let bank_idx = img.bank_index_of(b.code_off);
            let shift = bank_shifts[bank_idx];
            let bank_rt_base = region + bank_rt_offs[bank_idx];
            let enter = bank_rt_base + img.stubs[0] as usize * 4;
            let code = region + b.code_off as usize + shift;
            blocks.insert(b.ip, (enter, code, bi));
        }
        Some(Self { region, region_len: len, bank_shifts, img, blocks })
    }

    #[inline]
    fn host_addr(&self, off: u32) -> usize {
        let shift = if self.bank_shifts.len() <= 1 {
            0
        } else {
            self.bank_shifts[self.img.bank_index_of(off)]
        };
        self.region + off as usize + shift
    }

    #[inline]
    pub(in crate::emu) fn block_entry(&self, ip: u64) -> Option<(usize, usize)> {
        self.blocks.get(&ip).map(|&(enter, code, _)| (enter, code))
    }

    #[inline]
    pub(in crate::emu) fn guest_count(&self, ip: u64) -> Option<usize> {
        self.blocks.get(&ip).map(|&(_, _, i)| self.img.blocks[i].guest as usize)
    }

    #[cfg(test)]
    pub(in crate::emu) fn hot_words(&self, ip: u64) -> &[u32] {
        let (_, _, i) = self.blocks[&ip];
        self.img.hot_words_of(&self.img.blocks[i])
    }

    #[cfg(test)]
    pub(in crate::emu) fn cold_words(&self, ip: u64) -> &[u32] {
        let (_, _, i) = self.blocks[&ip];
        self.img.cold_words_of(&self.img.blocks[i])
    }

    #[inline]
    pub(in crate::emu) fn has_conditional_tail(&self, ip: u64) -> bool {
        self.blocks.get(&ip).is_some_and(|&(_, _, i)| {
            self.img.decisions.binary_search(&(i as u32)).is_ok()
        })
    }

    #[inline]
    pub(in crate::emu) fn contains(&self, ip: u64) -> bool {
        self.blocks.contains_key(&ip)
    }

    /// Apply intra-batch `link_pass` (direct `b`/`bl`, fallthrough `nop`, and `try_patch_cond_branch`).
    /// Returns `(total_linked, fallthrough_nops, cond_branches_patched)`.
    pub(in crate::emu) unsafe fn apply_intra_links(&mut self) -> (usize, usize, usize) {
        let mut total = 0usize;
        let mut nops = 0usize;
        let mut conds = 0usize;
        {
            let _w = JitWrite::new();
            for b in &self.img.blocks {
                let lo = b.link_lo as usize;
                let hi = lo + b.link_n as usize;
                for li in lo..hi {
                    let l = self.img.links[li];
                    let Some(&(_, code, tb)) = self.blocks.get(&l.target) else {
                        continue;
                    };
                    if self.img.blocks[tb].host_entry {
                        continue;
                    }
                    let site = self.host_addr(l.site_off);
                    if !reach(site, code) {
                        continue;
                    }
                    let cell = &*(site as *const AtomicU32);
                    let old = cell.load(Ordering::Relaxed);
                    if code == site + 4 && (old & 0xFC00_0000) == 0x1400_0000 {
                        cell.store(0xD503_201F, Ordering::Relaxed);
                        nops += 1;
                    } else {
                        store_b(site, code);
                    }
                    if l.cond_off != u32::MAX {
                        let cond_site = self.host_addr(l.cond_off);
                        if try_patch_cond_branch(cond_site, code).is_some() {
                            conds += 1;
                        }
                    }
                    total += 1;
                }
            }
        }
        icache_invalidate(self.region as *mut u8, self.region_len);
        (total, nops, conds)
    }
}

impl Drop for VerifyAotBatch {
    fn drop(&mut self) {
        unsafe { free_jit(self.region as *mut u8, self.region_len) };
    }
}
