//! Opt-in pipeline lifecycle & variant tracing (`PORT_PIPELINE_TRACE=1` or `--frame-breakdown`).
//!
//! Captures request -> ready -> first-use timestamps, 1-based frame sequence, queue/list ordinal,
//! OS caller thread ID (`pthread_threadid_np`), cache outcome (`memory_hit`, `in_flight_wait_hit`,
//! `archive_hit`, `compiled`), build reason (`create`, `tbuf_respec`, `lazy_icb`), and full
//! [`ContributorKey`] stage/recipe/device/variant inputs so critical-path stalls can be separated
//! cleanly from background worker compilation.
//!
//! Attachment and selected-recipe diagnostics also need pipeline identities.
//! Neither turns on collection of the full lifecycle window.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

pub use dxil_metal::pso_cache::{CacheBuildMeta, CacheOutcomeKind};

use crate::metal::passtiming::{self, ContributorKey};

const MAX_RETAINED_EVENTS: usize = 32_768;
const FIRST_USE_WORDS: usize = 1024; // 65,536 lock-free contributor IDs.

static FORCE_ENABLED: AtomicBool = AtomicBool::new(false);
static EVENT_SEQ: AtomicU64 = AtomicU64::new(1);
static FIRST_USE_BITS: [AtomicU64; FIRST_USE_WORDS] = [const { AtomicU64::new(0) }; FIRST_USE_WORDS];

fn env_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        crate::metal::env_canonical_or_alias("PORT_PIPELINE_TRACE", "AW2_PIPELINE_TRACE")
            .is_some_and(|v| crate::metal::parse_bool_knob(&v))
    })
}

/// Programmatically enable pipeline lifecycle tracing (used by `--frame-breakdown`).
pub fn enable_programmatic() {
    FORCE_ENABLED.store(true, Ordering::Release);
}

/// Whether a consumer needs portable keys and the Present frame counter.
#[inline(always)]
pub fn enabled() -> bool {
    track_submissions() || crate::metal::cmdlist::depth_trace_enabled()
}

pub(in crate::metal) fn track_submissions() -> bool {
    collect_window() || crate::metal::recipe_trace::enabled()
}

#[inline(always)]
pub(in crate::metal) fn collect_window() -> bool {
    FORCE_ENABLED.load(Ordering::Relaxed) || env_enabled()
}

/// Why a device PSO lookup or compilation was initiated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipelineBuildReason {
    Create,
    TbufRespec,
    LazyIcb,
}

impl PipelineBuildReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::TbufRespec => "tbuf_respec",
            Self::LazyIcb => "lazy_icb",
        }
    }
}

/// First submitted draw/dispatch/ICB encoding that bound this contributor variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipelineFirstUse {
    /// Frame in which the caller encoded the work.
    pub frame: u64,
    /// Frame that owns the queue and list ordinal on the GPU timeline.
    pub submit_frame: u64,
    pub ts_ns: u64,
    pub queue: u8,
    pub list_ord: u32,
    pub caller_host_tid: u64,
}

/// One pipeline request -> ready -> first-use lifecycle event.
#[derive(Clone, Debug)]
pub struct PipelineLifecycleEvent {
    pub event_seq: u64,
    pub pso_uid: u64,
    pub contrib_id: u32,
    pub contributor: ContributorKey,
    pub reason: PipelineBuildReason,
    pub outcome: CacheOutcomeKind,
    pub request_frame: u64,
    pub ready_frame: u64,
    pub request_ts_ns: u64,
    pub ready_ts_ns: u64,
    pub total_us: f64,
    pub lookup_us: f64,
    pub wait_us: f64,
    pub compile_us: f64,
    pub caller_host_tid: u64,
    pub in_prewarm: bool,
    pub first_use: Option<PipelineFirstUse>,
}

/// Frame-windowed snapshot of pipeline lifecycle events.
#[derive(Clone, Debug, Default)]
pub struct PipelineLifecycleSnapshot {
    pub window_start_frame: u64,
    pub window_end_frame: Option<u64>,
    pub total_recorded: u64,
    pub dropped_overflow: u64,
    pub in_window_builds: u64,
    pub in_window_first_uses: u64,
    pub compiled_count: u64,
    pub archive_hit_count: u64,
    pub memory_hit_count: u64,
    pub in_flight_wait_count: u64,
    pub tbuf_respec_count: u64,
    pub lazy_icb_count: u64,
    pub events: Vec<PipelineLifecycleEvent>,
}

#[derive(Default)]
struct LifecycleState {
    window_configured: bool,
    window_closed: bool,
    start_frame: u64,
    end_exclusive: Option<u64>,
    dropped_overflow: u64,
    events: Vec<PipelineLifecycleEvent>,
    /// Maps `contrib_id` -> index of its most recent build event in `events`.
    by_contrib: HashMap<u32, usize>,
    /// Overflow first-use set for `contrib_id >= FIRST_USE_WORDS * 64`.
    first_use_overflow: HashSet<u32>,
}

impl LifecycleState {
    #[inline]
    fn accepts_frame(&self, frame: u64) -> bool {
        if !self.window_configured {
            return true;
        }
        frame >= self.start_frame && self.end_exclusive.is_none_or(|e| frame < e)
    }

    fn build_snapshot(&self) -> PipelineLifecycleSnapshot {
        let mut snap = PipelineLifecycleSnapshot {
            window_start_frame: self.start_frame,
            window_end_frame: self.end_exclusive,
            total_recorded: self.events.len() as u64,
            dropped_overflow: self.dropped_overflow,
            ..Default::default()
        };
        for ev in &self.events {
            let build_in_win = self.accepts_frame(ev.request_frame) || self.accepts_frame(ev.ready_frame);
            let first_use_in_win = ev.first_use.is_some_and(|fu| {
                self.accepts_frame(fu.frame) || self.accepts_frame(fu.submit_frame)
            });
            if !build_in_win && !first_use_in_win {
                continue;
            }
            if build_in_win {
                snap.in_window_builds += 1;
                match ev.outcome {
                    CacheOutcomeKind::Compiled => snap.compiled_count += 1,
                    CacheOutcomeKind::ArchiveHit => snap.archive_hit_count += 1,
                    CacheOutcomeKind::MemoryHit => snap.memory_hit_count += 1,
                    CacheOutcomeKind::InFlightWaitHit => snap.in_flight_wait_count += 1,
                }
                match ev.reason {
                    PipelineBuildReason::Create => {}
                    PipelineBuildReason::TbufRespec => snap.tbuf_respec_count += 1,
                    PipelineBuildReason::LazyIcb => snap.lazy_icb_count += 1,
                }
            }
            if first_use_in_win {
                snap.in_window_first_uses += 1;
            }
            snap.events.push(ev.clone());
        }
        snap
    }
}

fn state() -> &'static Mutex<LifecycleState> {
    static ST: OnceLock<Mutex<LifecycleState>> = OnceLock::new();
    ST.get_or_init(|| Mutex::new(LifecycleState::default()))
}

/// Configure a frame-scoped capture window `[start_frame, end_exclusive)` for pipeline lifecycle
/// snapshots. Earlier builds remain indexed so pre-window compiles that hit first-use inside the
/// window still carry full request/ready provenance.
pub fn configure_window(start_frame: u64, end_exclusive: Option<u64>) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.window_configured = true;
    g.window_closed = false;
    g.start_frame = start_frame;
    g.end_exclusive = end_exclusive;
}

/// Seal the active capture window at `end_exclusive`.
pub fn close_window(end_exclusive: u64) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.window_closed = true;
    g.end_exclusive = Some(match g.end_exclusive {
        Some(cur) => cur.min(end_exclusive),
        None => end_exclusive,
    });
}

/// Non-blocking [`close_window`] safe for watchdog paths.
pub fn try_close_window(end_exclusive: u64) {
    if let Ok(mut g) = state().try_lock() {
        g.window_closed = true;
        g.end_exclusive = Some(match g.end_exclusive {
            Some(cur) => cur.min(end_exclusive),
            None => end_exclusive,
        });
    }
}

/// Snapshot the active window's pipeline lifecycle events.
pub fn take_window_snapshot() -> Option<PipelineLifecycleSnapshot> {
    if !collect_window() {
        return None;
    }
    let mut g = state().lock().ok()?;
    g.window_closed = true;
    Some(g.build_snapshot())
}

/// Non-blocking snapshot safe for watchdog/crash paths.
pub fn try_peek_window_snapshot() -> Option<PipelineLifecycleSnapshot> {
    if !collect_window() {
        return None;
    }
    let g = state().try_lock().ok()?;
    Some(g.build_snapshot())
}

/// Timestamp + frame token captured immediately before a `PipelineCache` lookup/build.
#[derive(Clone, Copy)]
pub struct BuildStartToken {
    pub frame: u64,
    pub ts_ns: u64,
}

#[inline(always)]
pub fn begin_build() -> Option<BuildStartToken> {
    if !collect_window() {
        return None;
    }
    Some(BuildStartToken {
        frame: passtiming::current_submit_frame(),
        ts_ns: passtiming::host_now_ns(),
    })
}

/// Record a completed pipeline build, archive hit, memory hit, `air_tbuf` re-specialization, or
/// lazy ICB compilation.
#[allow(clippy::too_many_arguments)]
pub fn finish_build(
    start: Option<BuildStartToken>,
    pso_uid: u64,
    contrib_id: u32,
    contributor: ContributorKey,
    reason: PipelineBuildReason,
    meta: CacheBuildMeta,
) {
    crate::metal::recipe_trace::ready(&contributor);
    let Some(start) = start else {
        return;
    };
    let ready_ts_ns = passtiming::host_now_ns();
    let ready_frame = passtiming::current_submit_frame();
    let total_ns = ready_ts_ns.saturating_sub(start.ts_ns);
    let ev = PipelineLifecycleEvent {
        event_seq: EVENT_SEQ.fetch_add(1, Ordering::Relaxed),
        pso_uid,
        contrib_id,
        contributor,
        reason,
        outcome: meta.outcome,
        request_frame: start.frame,
        ready_frame,
        request_ts_ns: start.ts_ns,
        ready_ts_ns,
        total_us: total_ns as f64 / 1e3,
        lookup_us: meta.lookup_ns as f64 / 1e3,
        wait_us: meta.wait_ns as f64 / 1e3,
        compile_us: meta.compile_ns as f64 / 1e3,
        caller_host_tid: passtiming::current_host_tid(),
        in_prewarm: crate::metal::pso_manifest::is_prewarming(),
        first_use: None,
    };
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if g.events.len() >= MAX_RETAINED_EVENTS {
        g.dropped_overflow += 1;
        return;
    }
    let idx = g.events.len();
    g.events.push(ev);
    if contrib_id != 0 {
        g.by_contrib.insert(contrib_id, idx);
    }
}

/// Candidates belong to one command-list recording until the queue accepts it.
#[derive(Clone, Default)]
pub(crate) struct PendingFirstUses {
    uses: HashMap<u32, EncodedUse>,
    pub(in crate::metal) recipes: crate::metal::recipe_trace::Pending,
}

#[derive(Clone)]
struct EncodedUse {
    event_index: usize,
    frame: u64,
    ts_ns: u64,
    caller_host_tid: u64,
}

impl PendingFirstUses {
    #[inline]
    pub(crate) fn record(&mut self, id: u32) {
        if id == 0 || !collect_window() {
            return;
        }
        let word = id as usize / 64;
        let mask = 1u64 << (id % 64);
        if word < FIRST_USE_WORDS && FIRST_USE_BITS[word].load(Ordering::Relaxed) & mask != 0 {
            return;
        }
        self.record_candidate(id, word >= FIRST_USE_WORDS);
    }

    #[cold]
    fn record_candidate(&mut self, id: u32, overflow: bool) {
        let std::collections::hash_map::Entry::Vacant(entry) = self.uses.entry(id) else {
            return;
        };
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        if overflow && g.first_use_overflow.contains(&id) {
            return;
        }
        // A later build can reuse the contributor ID before this list is submitted.
        if let Some(&event_index) = g.by_contrib.get(&id) {
            entry.insert(EncodedUse {
                event_index,
                frame: passtiming::current_submit_frame(),
                ts_ns: passtiming::host_now_ns(),
                caller_host_tid: passtiming::current_host_tid(),
            });
        }
    }

    pub(crate) fn clear(&mut self) {
        self.uses.clear();
        self.recipes.clear();
    }

    pub(crate) fn submitted(&mut self, submit_frame: u64, queue: u8, list_ord: u32) {
        if self.uses.is_empty() {
            return;
        }
        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        for (id, encoded) in self.uses.drain() {
            let word = id as usize / 64;
            let mask = 1u64 << (id % 64);
            let first = if word < FIRST_USE_WORDS {
                FIRST_USE_BITS[word].fetch_or(mask, Ordering::Relaxed) & mask == 0
            } else {
                g.first_use_overflow.insert(id)
            };
            if first {
                g.events[encoded.event_index].first_use = Some(PipelineFirstUse {
                    frame: encoded.frame,
                    submit_frame,
                    ts_ns: encoded.ts_ns,
                    queue,
                    list_ord,
                    caller_host_tid: encoded.caller_host_tid,
                });
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn reset_for_test() {
    for w in &FIRST_USE_BITS {
        w.store(0, Ordering::Release);
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    *g = LifecycleState::default();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::passtiming::{
        intern_contributor, PipelineStageKeys, PipelineVariantInputs,
    };

    #[test]
    fn lifecycle_captures_worker_vs_critical_build_and_first_use_once() {
        reset_for_test();
        enable_programmatic();

        let frame = passtiming::current_submit_frame();
        configure_window(frame, Some(frame + 2));

        let key_worker = ContributorKey {
            shader_key: 0xfeed_0001,
            tag: None,
            pso_kind: "compute",
            pso_uid: 9001,
            portable_recipe_key: Some(0x1111_2222_3333_4444_5555_6666_7777_8888),
            base_device_key: Some(0xaaaa),
            device_key: Some(0xbbbb),
            stages: PipelineStageKeys { cs: Some(0xfeed_0001), ..Default::default() },
            stage_producers: Default::default(),
            variant: PipelineVariantInputs {
                pin_tg: true,
                threadgroup: [8, 8, 1],
                immut_opt: true,
                ..Default::default()
            },
        };
        let cid_worker = intern_contributor(key_worker.clone());

        // Simulate a background worker thread compiling the PSO before the main thread binds it.
        let key_worker_bg = key_worker.clone();
        let worker_tid = std::thread::spawn(move || {
            let tok = begin_build();
            let tid = passtiming::current_host_tid();
            finish_build(
                tok,
                9001,
                cid_worker,
                key_worker_bg,
                PipelineBuildReason::Create,
                CacheBuildMeta {
                    outcome: CacheOutcomeKind::Compiled,
                    lookup_ns: 20_000,
                    wait_ns: 0,
                    compile_ns: 1_500_000,
                },
            );
            tid
        })
        .join()
        .unwrap();

        // Now simulate a lazy `tbuf_respec` inline on the render thread + immediate first-use.
        let main_tid = passtiming::current_host_tid();
        let key_respec = ContributorKey {
            shader_key: 0xfeed_0002,
            tag: None,
            pso_kind: "compute",
            pso_uid: 9002,
            portable_recipe_key: Some(0x9999),
            base_device_key: Some(0xcccc),
            device_key: Some(0xdddd),
            stages: PipelineStageKeys { cs: Some(0xfeed_0002), ..Default::default() },
            stage_producers: Default::default(),
            variant: PipelineVariantInputs {
                tbuf_has_read: true,
                tbuf_read_mask: 0x15,
                tbuf_spec_gen: 1,
                ..Default::default()
            },
        };
        let cid_respec = intern_contributor(key_respec.clone());
        let tok2 = begin_build();
        finish_build(
            tok2,
            9002,
            cid_respec,
            key_respec,
            PipelineBuildReason::TbufRespec,
            CacheBuildMeta {
                outcome: CacheOutcomeKind::Compiled,
                lookup_ns: 5_000,
                wait_ns: 0,
                compile_ns: 800_000,
            },
        );

        // First-use of both on the render thread (calling twice must only stamp first use).
        let mut worker_uses = PendingFirstUses::default();
        worker_uses.record(cid_worker);
        worker_uses.submitted(frame, 0, 2);
        worker_uses.record(cid_worker);
        worker_uses.submitted(frame, 0, 9);
        let mut respec_uses = PendingFirstUses::default();
        respec_uses.record(cid_respec);
        respec_uses.submitted(frame, 0, 3);

        close_window(frame + 2);
        let snap = take_window_snapshot().expect("lifecycle snapshot");
        assert_eq!(snap.in_window_builds, 2);
        assert_eq!(snap.in_window_first_uses, 2);
        assert_eq!(snap.compiled_count, 2);
        assert_eq!(snap.tbuf_respec_count, 1);

        let ev_w = snap.events.iter().find(|e| e.contrib_id == cid_worker).expect("worker ev");
        assert_eq!(ev_w.caller_host_tid, worker_tid);
        assert_ne!(ev_w.caller_host_tid, main_tid);
        let fu_w = ev_w.first_use.expect("worker first_use");
        assert_eq!(fu_w.caller_host_tid, main_tid);
        assert_eq!(fu_w.list_ord, 2, "second note_first_use must not overwrite first_use");
        assert!(fu_w.ts_ns >= ev_w.ready_ts_ns);

        let ev_r = snap.events.iter().find(|e| e.contrib_id == cid_respec).expect("respec ev");
        assert_eq!(ev_r.reason, PipelineBuildReason::TbufRespec);
        assert_eq!(ev_r.caller_host_tid, main_tid);
        assert_eq!(ev_r.contributor.variant.tbuf_read_mask, 0x15);
        assert_eq!(ev_r.contributor.variant.tbuf_spec_gen, 1);
        let fu_r = ev_r.first_use.expect("respec first_use");
        assert_eq!(fu_r.caller_host_tid, main_tid);
        assert_eq!(fu_r.list_ord, 3);
    }
}
