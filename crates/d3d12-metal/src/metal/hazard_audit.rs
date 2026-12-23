//! Single-frame runtime D3D12-to-Metal barrier & resource hazard auditor
//! (`PORT_DIAG_HAZARD_AUDIT`) plus deduplicated pipeline-creation failure telemetry.
//!
//! Zero overhead on the hot path when inactive: every command-list hook checks a
//! single relaxed `AtomicU8` load ([`is_capturing`]) and keeps all diagnostic
//! tracking tables inside this module instead of widening `IntraComputeState`.
//!
//! Activate either by setting `PORT_DIAG_HAZARD_AUDIT=<present_frame>` (`>= 1`)
//! or programmatically via [`arm_next_frame`]. Optionally set
//! `PORT_DIAG_HAZARD_AUDIT_LOG=<path>` to also emit a compact pass trace and
//! deduplicated report for that single captured frame.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

use objc2_metal::{MTLPixelFormat, MTLStages};

use super::cmdlist::Barrier;
use super::pipeline::{READS_BUF, READS_TEX};
use super::resource::Resource;

const IDLE: u8 = 0;
const ARMED: u8 = 1;
const CAPTURING: u8 = 2;

const MAX_PIPELINE_FAILURE_SAMPLES: usize = 64;
const MAX_TRACE_LINES: usize = 16_384;
const MAX_HAZARD_SAMPLES: usize = 8;

static STATE: AtomicU8 = AtomicU8::new(IDLE);
static PIPELINE_FAILURE_TOTAL: AtomicU64 = AtomicU64::new(0);

#[inline(always)]
pub fn is_capturing() -> bool {
    STATE.load(Ordering::Relaxed) == CAPTURING
}

/// Arm the auditor to capture the next complete presented frame.
pub fn arm_next_frame() {
    let _ = STATE.compare_exchange(IDLE, ARMED, Ordering::AcqRel, Ordering::Acquire);
}

fn env_target_frame() -> Option<u64> {
    static ENV: OnceLock<Option<u64>> = OnceLock::new();
    *ENV.get_or_init(|| {
        std::env::var("PORT_DIAG_HAZARD_AUDIT")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&n| n >= 1)
    })
}

fn env_log_path() -> Option<String> {
    std::env::var("PORT_DIAG_HAZARD_AUDIT_LOG")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------------------
// Deduplicated pipeline-creation failure telemetry (always on, cold path only)
// ---------------------------------------------------------------------------

/// Snapshot of deduplicated D3D12/Metal pipeline creation failures observed so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PipelineFailureSnapshot {
    pub total: u64,
    pub unique_count: usize,
    pub truncated: bool,
    /// `(normalized_message, count)` sorted descending by count then message.
    pub samples: Vec<(String, u64)>,
}

struct PipelineFailureLog {
    counts: HashMap<String, u64>,
    truncated: bool,
}

fn failure_log() -> &'static Mutex<PipelineFailureLog> {
    static LOG: OnceLock<Mutex<PipelineFailureLog>> = OnceLock::new();
    LOG.get_or_init(|| {
        Mutex::new(PipelineFailureLog {
            counts: HashMap::new(),
            truncated: false,
        })
    })
}

/// Normalize hex addresses/hashes and byte counts so distinct PSOs hitting the
/// same root-cause error collapse cleanly under one sample entry.
fn normalize_failure_message(raw: &str) -> String {
    let first_line = raw.lines().next().unwrap_or(raw).trim();
    let mut out = String::with_capacity(first_line.len().min(280));
    let bytes = first_line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && out.len() < 260 {
        if i + 2 < bytes.len()
            && bytes[i] == b'0'
            && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X')
            && bytes[i + 2].is_ascii_hexdigit()
        {
            let start = i + 2;
            let mut j = start;
            while j < bytes.len() && bytes[j].is_ascii_hexdigit() {
                j += 1;
            }
            if j - start >= 6 {
                out.push_str("0x<hex>");
            } else {
                out.push_str(&first_line[i..j]);
            }
            i = j;
            continue;
        }
        // Collapse standalone 16+ hex-digit shader/PSO keys.
        if bytes[i].is_ascii_hexdigit() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_hexdigit() {
                j += 1;
            }
            if j - i >= 16 && (j == bytes.len() || !bytes[j].is_ascii_alphanumeric()) {
                out.push_str("<hash>");
                i = j;
                continue;
            }
        }
        let ch = first_line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    if i < bytes.len() {
        out.push_str("...");
    }
    out
}

/// Record a failed D3D12 pipeline, root-signature, or state-object creation.
pub fn record_pipeline_failure(api: &str, detail: &str) {
    PIPELINE_FAILURE_TOTAL.fetch_add(1, Ordering::Relaxed);
    let norm = format!("{api}: {}", normalize_failure_message(detail));
    let mut g = failure_log().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = g.counts.get_mut(&norm) {
        *c = c.saturating_add(1);
    } else if g.counts.len() < MAX_PIPELINE_FAILURE_SAMPLES {
        g.counts.insert(norm, 1);
    } else {
        g.truncated = true;
    }
}

/// Return the deduplicated pipeline-creation failure snapshot without resetting it.
pub fn pipeline_failure_snapshot() -> PipelineFailureSnapshot {
    let total = PIPELINE_FAILURE_TOTAL.load(Ordering::Relaxed);
    if total == 0 {
        return PipelineFailureSnapshot::default();
    }
    let g = failure_log().lock().unwrap_or_else(|e| e.into_inner());
    let mut samples: Vec<(String, u64)> = g.counts.iter().map(|(k, &v)| (k.clone(), v)).collect();
    samples.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    PipelineFailureSnapshot {
        total,
        unique_count: samples.len(),
        truncated: g.truncated,
        samples,
    }
}

// ---------------------------------------------------------------------------
// Single-frame CPU hazard auditor (`PORT_DIAG_HAZARD_AUDIT`)
// ---------------------------------------------------------------------------

/// Lightweight descriptor of a live resource captured during an audit frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceTag {
    pub ptr: usize,
    pub dim: u32,
    pub format_name: &'static str,
    pub is_narrow_float: bool,
}

impl ResourceTag {
    /// Safety: `ptr` must be a valid `*const Resource` for the duration of this call.
    pub unsafe fn from_ptr(ptr: usize) -> Self {
        if ptr == 0 {
            return Self {
                ptr: 0,
                dim: 0,
                format_name: "null",
                is_narrow_float: false,
            };
        }
        let r = unsafe { &*(ptr as *const Resource) };
        let (format_name, is_narrow_float) = format_tag(r.mtl_format, r.desc.is_buffer());
        Self {
            ptr,
            dim: r.desc.Dimension,
            format_name,
            is_narrow_float,
        }
    }

    fn dim_label(self) -> &'static str {
        match self.dim {
            1 => "buf",
            2 => "tex1d",
            3 => "tex2d",
            4 => "tex3d",
            _ => "res",
        }
    }
}

fn format_tag(fmt: MTLPixelFormat, is_buffer: bool) -> (&'static str, bool) {
    if is_buffer {
        return ("buf", false);
    }
    match fmt {
        MTLPixelFormat::RGBA16Float => ("RGBA16F", true),
        MTLPixelFormat::RG16Float => ("RG16F", true),
        MTLPixelFormat::R16Float => ("R16F", true),
        MTLPixelFormat::RG11B10Float => ("RG11B10F", true),
        MTLPixelFormat::RGB9E5Float => ("RGB9E5F", true),
        MTLPixelFormat::RGBA32Float => ("RGBA32F", false),
        MTLPixelFormat::RG32Float => ("RG32F", false),
        MTLPixelFormat::R32Float => ("R32F", false),
        MTLPixelFormat::R32Uint => ("R32U", false),
        MTLPixelFormat::R32Sint => ("R32S", false),
        MTLPixelFormat::RG32Uint => ("RG32U", false),
        MTLPixelFormat::RGBA32Uint => ("RGBA32U", false),
        MTLPixelFormat::R16Uint => ("R16U", false),
        MTLPixelFormat::RG16Uint => ("RG16U", false),
        MTLPixelFormat::RGBA8Unorm => ("RGBA8", false),
        MTLPixelFormat::RGBA8Unorm_sRGB => ("RGBA8_sRGB", false),
        MTLPixelFormat::BGRA8Unorm => ("BGRA8", false),
        MTLPixelFormat::BGRA8Unorm_sRGB => ("BGRA8_sRGB", false),
        MTLPixelFormat::RGB10A2Unorm => ("RGB10A2", false),
        MTLPixelFormat::R8Unorm => ("R8", false),
        MTLPixelFormat::RG8Unorm => ("RG8", false),
        MTLPixelFormat::R16Unorm => ("R16", false),
        MTLPixelFormat::RG16Unorm => ("RG16", false),
        MTLPixelFormat::Depth32Float => ("D32F", false),
        MTLPixelFormat::Depth32Float_Stencil8 => ("D32F_S8", false),
        _ => ("other", false),
    }
}

#[derive(Debug, Clone)]
struct ShaderRef {
    key: u64,
    name: String,
    uav_classes: u8,
}

#[derive(Default)]
struct ClAuditState {
    enc_open: bool,
    enc_uav_writers: HashMap<usize, ShaderRef>,
    enc_uav_unknown_writer: Option<ShaderRef>,
    enc_readers: HashMap<usize, ShaderRef>,
    /// UAV writers within this command list not yet followed by an explicit
    /// D3D12 `Barrier::Uav`, `Transition(UAV -> *)`, `SplitEnd(UAV -> *)`,
    /// `Full`, or a `Dispatch -> Dispatch` `MTL4VisibilityOptions::Device`
    /// compute-encoder barrier.
    cl_unbarriered_uav_writers: HashMap<usize, ShaderRef>,
}

impl ClAuditState {
    fn clear_encoder_dispatch_deps(&mut self) {
        self.enc_uav_writers.clear();
        self.enc_uav_unknown_writer = None;
        self.enc_readers.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct HazardKey {
    kind: &'static str,
    producer: String,
    consumer: String,
    dim: &'static str,
    format: &'static str,
}

/// Summary of the most recent completed single-frame hazard audit (if any).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HazardAuditSummary {
    pub captured: bool,
    pub frame: u64,
    pub implicit_uav_barrier_enabled: bool,
    pub dispatches: u64,
    pub compute_encoders: u64,
    pub encoder_barriers: u64,
    pub d3d_barrier_items: u64,
    pub same_enc_uav_uav_exact: u64,
    pub same_enc_uav_uav_unknown: u64,
    pub same_enc_uav_srv_exact: u64,
    pub same_enc_srv_uav_exact: u64,
    pub cross_enc_uav_uav_exact: u64,
    pub cross_enc_uav_srv_exact: u64,
    pub redundant_transitions: u64,
    pub uav_to_uav_transitions: u64,
    pub duplicate_batch_barriers: u64,
    pub global_uav_barriers: u64,
    pub unmatched_split_begins: u64,
    pub unmatched_split_ends: u64,
    pub narrow_float_uav_or_rt_transitions: u64,
    pub top_hazards: Vec<String>,
    pub log_path: Option<String>,
}

#[derive(Default)]
struct AuditState {
    env_fired: bool,
    lists: HashMap<usize, ClAuditState>,
    open_splits: HashSet<(usize, u32)>,
    tags: HashMap<usize, ResourceTag>,
    hazards: BTreeMap<HazardKey, u64>,
    implicit_uav_barrier_enabled: bool,
    dispatches: u64,
    compute_encoders: u64,
    encoder_barriers: u64,
    d3d_barrier_items: u64,
    same_enc_uav_uav_exact: u64,
    same_enc_uav_uav_unknown: u64,
    same_enc_uav_srv_exact: u64,
    same_enc_srv_uav_exact: u64,
    cross_enc_uav_uav_exact: u64,
    cross_enc_uav_srv_exact: u64,
    redundant_transitions: u64,
    uav_to_uav_transitions: u64,
    duplicate_batch_barriers: u64,
    global_uav_barriers: u64,
    unmatched_split_ends: u64,
    narrow_float_uav_or_rt_transitions: u64,
    record_trace: bool,
    trace_lines: Vec<String>,
    trace_truncated: bool,
    last_summary: HazardAuditSummary,
}

impl AuditState {
    fn reset_frame(&mut self, record_trace: bool) {
        self.lists.clear();
        self.open_splits.clear();
        self.tags.clear();
        self.hazards.clear();
        self.implicit_uav_barrier_enabled = false;
        self.dispatches = 0;
        self.compute_encoders = 0;
        self.encoder_barriers = 0;
        self.d3d_barrier_items = 0;
        self.same_enc_uav_uav_exact = 0;
        self.same_enc_uav_uav_unknown = 0;
        self.same_enc_uav_srv_exact = 0;
        self.same_enc_srv_uav_exact = 0;
        self.cross_enc_uav_uav_exact = 0;
        self.cross_enc_uav_srv_exact = 0;
        self.redundant_transitions = 0;
        self.uav_to_uav_transitions = 0;
        self.duplicate_batch_barriers = 0;
        self.global_uav_barriers = 0;
        self.unmatched_split_ends = 0;
        self.narrow_float_uav_or_rt_transitions = 0;
        self.record_trace = record_trace;
        self.trace_lines.clear();
        self.trace_truncated = false;
    }

    fn push_trace(&mut self, line: String) {
        if !self.record_trace {
            return;
        }
        if self.trace_lines.len() < MAX_TRACE_LINES {
            self.trace_lines.push(line);
        } else {
            self.trace_truncated = true;
        }
    }

    fn record_hazard(
        &mut self,
        kind: &'static str,
        prev: &ShaderRef,
        cur_name: &str,
        cur_key: u64,
        tag: Option<ResourceTag>,
        cl_id: usize,
        res_ptr: usize,
    ) {
        let hk = HazardKey {
            kind,
            producer: format!("{}({:016x})", prev.name, prev.key),
            consumer: format!("{cur_name}({cur_key:016x})"),
            dim: tag.map_or("any", ResourceTag::dim_label),
            format: tag.map_or("any", |t| t.format_name),
        };
        let entry = self.hazards.entry(hk).or_insert(0);
        *entry += 1;
        if *entry == 1 && self.record_trace {
            self.push_trace(format!(
                "HAZARD cl={cl_id:#x} kind={kind} {}({:016x}) -> {cur_name}({cur_key:016x}) res={res_ptr:#x} {}:{}",
                prev.name,
                prev.key,
                tag.map_or("any", ResourceTag::dim_label),
                tag.map_or("any", |t| t.format_name),
            ));
        }
    }
}

fn state() -> &'static Mutex<AuditState> {
    static ST: OnceLock<Mutex<AuditState>> = OnceLock::new();
    ST.get_or_init(|| Mutex::new(AuditState::default()))
}

fn record_tags(st: &mut AuditState, ptrs: &[usize]) {
    for &p in ptrs {
        if p != 0 && !st.tags.contains_key(&p) {
            let tag = unsafe { ResourceTag::from_ptr(p) };
            st.tags.insert(p, tag);
        }
    }
}

pub fn on_cmdlist_reset(cl_id: usize) {
    if !is_capturing() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.lists.remove(&cl_id);
}

pub fn on_compute_encoder_open(cl_id: usize) {
    if !is_capturing() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.compute_encoders += 1;
    let cl = st.lists.entry(cl_id).or_default();
    cl.enc_open = true;
    cl.clear_encoder_dispatch_deps();
    st.push_trace(format!("OPEN_CS cl={cl_id:#x}"));
}

pub fn on_compute_encoder_close(cl_id: usize) {
    if !is_capturing() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cl) = st.lists.get_mut(&cl_id) {
        cl.enc_open = false;
        cl.clear_encoder_dispatch_deps();
    }
    st.push_trace(format!("CLOSE_CS cl={cl_id:#x}"));
}

pub fn on_compute_encoder_barrier(cl_id: usize, after: MTLStages, before: MTLStages) {
    if !is_capturing() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    on_compute_encoder_barrier_locked(&mut st, cl_id, after, before);
}

fn on_compute_encoder_barrier_locked(
    st: &mut AuditState,
    cl_id: usize,
    after: MTLStages,
    before: MTLStages,
) {
    st.encoder_barriers += 1;
    if after.contains(MTLStages::Dispatch) && before.contains(MTLStages::Dispatch) {
        if let Some(cl) = st.lists.get_mut(&cl_id) {
            cl.clear_encoder_dispatch_deps();
            // All callers emit `MTL4VisibilityOptions::Device`, so this barrier
            // also synchronizes prior command-list UAV writes on the GPU; do not
            // misreport subsequent dispatches in the same encoder as cross-encoder hazards.
            cl.cl_unbarriered_uav_writers.clear();
        }
    }
    st.push_trace(format!(
        "ENC_BAR cl={cl_id:#x} after={after:?} before={before:?}"
    ));
}

pub fn on_barriers(cl_id: usize, items: &[Barrier]) {
    if !is_capturing() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let mut batch_seen: HashSet<(u8, usize, u32)> = HashSet::new();
    for item in items {
        st.d3d_barrier_items += 1;
        match *item {
            Barrier::Transition(r, s0, s1) => {
                if r != 0 && !batch_seen.insert((0, r, u32::MAX)) {
                    st.duplicate_batch_barriers += 1;
                }
                if s0 == s1 {
                    st.redundant_transitions += 1;
                    if s0 == 0x8 {
                        st.uav_to_uav_transitions += 1;
                    }
                }
                if r != 0 {
                    record_tags(&mut st, &[r]);
                    if ((s0 | s1) & (0x4 | 0x8)) != 0
                        && st.tags.get(&r).is_some_and(|t| t.is_narrow_float)
                    {
                        st.narrow_float_uav_or_rt_transitions += 1;
                    }
                    if (s0 & 0x8) != 0 {
                        if let Some(cl) = st.lists.get_mut(&cl_id) {
                            cl.cl_unbarriered_uav_writers.remove(&r);
                        }
                    }
                }
                st.push_trace(format!("D3D_BAR cl={cl_id:#x} T res={r:#x} {s0:#x}->{s1:#x}"));
            }
            Barrier::SplitBegin(r, sub, s0, s1) => {
                if r != 0 && !batch_seen.insert((1, r, sub)) {
                    st.duplicate_batch_barriers += 1;
                }
                if s0 == s1 {
                    st.redundant_transitions += 1;
                }
                if r != 0 {
                    st.open_splits.insert((r, sub));
                }
                st.push_trace(format!(
                    "D3D_BAR cl={cl_id:#x} SB res={r:#x} sub={sub} {s0:#x}->{s1:#x}"
                ));
            }
            Barrier::SplitEnd(r, sub, s0, s1) => {
                if r != 0 && !batch_seen.insert((2, r, sub)) {
                    st.duplicate_batch_barriers += 1;
                }
                if r != 0 {
                    if !st.open_splits.remove(&(r, sub)) {
                        st.unmatched_split_ends += 1;
                    }
                    if (s0 & 0x8) != 0 {
                        if let Some(cl) = st.lists.get_mut(&cl_id) {
                            cl.cl_unbarriered_uav_writers.remove(&r);
                        }
                    }
                }
                st.push_trace(format!(
                    "D3D_BAR cl={cl_id:#x} SE res={r:#x} sub={sub} {s0:#x}->{s1:#x}"
                ));
            }
            Barrier::Uav(r) => {
                if !batch_seen.insert((3, r, 0)) {
                    st.duplicate_batch_barriers += 1;
                }
                if r == 0 {
                    st.global_uav_barriers += 1;
                    if let Some(cl) = st.lists.get_mut(&cl_id) {
                        cl.cl_unbarriered_uav_writers.clear();
                    }
                } else if let Some(cl) = st.lists.get_mut(&cl_id) {
                    cl.cl_unbarriered_uav_writers.remove(&r);
                }
                st.push_trace(format!("D3D_BAR cl={cl_id:#x} UAV res={r:#x}"));
            }
            Barrier::Full => {
                if let Some(cl) = st.lists.get_mut(&cl_id) {
                    cl.cl_unbarriered_uav_writers.clear();
                }
                st.push_trace(format!("D3D_BAR cl={cl_id:#x} FULL"));
            }
        }
    }
}

/// Record one compute dispatch after its encoder has been opened/barriered.
///
/// Safety: any non-zero pointers inside `uavs` / `reads` must be valid
/// `*const Resource` handles (pass `tags_override` in unit tests without live resources).
#[allow(clippy::too_many_arguments)]
pub fn on_compute_dispatch(
    cl_id: usize,
    shader_key: u64,
    shader_name: &str,
    uavs: Option<&[usize]>,
    reads: Option<&[usize]>,
    uav_classes: u8,
    read_classes: u8,
    implicit_uav_barrier_enabled: bool,
) {
    if !is_capturing() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(us) = uavs {
        record_tags(&mut st, us);
    }
    if let Some(rs) = reads {
        record_tags(&mut st, rs);
    }
    on_compute_dispatch_locked(
        &mut st,
        cl_id,
        shader_key,
        shader_name,
        uavs,
        reads,
        uav_classes,
        read_classes,
        implicit_uav_barrier_enabled,
    );
}

#[allow(clippy::too_many_arguments)]
fn on_compute_dispatch_locked(
    st: &mut AuditState,
    cl_id: usize,
    shader_key: u64,
    shader_name: &str,
    uavs: Option<&[usize]>,
    reads: Option<&[usize]>,
    uav_classes: u8,
    read_classes: u8,
    implicit_uav_barrier_enabled: bool,
) {
    st.dispatches += 1;
    st.implicit_uav_barrier_enabled |= implicit_uav_barrier_enabled;
    let cur_uav_cls = if uav_classes == 0 && uavs.is_none_or(|u| !u.is_empty()) {
        READS_TEX | READS_BUF
    } else {
        uav_classes
    };

    // Collect hits before mutating `st.hazards` so borrows stay cleanly split.
    let mut hits: Vec<(&'static str, ShaderRef, usize)> = Vec::new();
    let mut hit_same_uav_uav = 0u64;
    let mut hit_same_uav_uav_unk = 0u64;
    let mut hit_same_uav_srv = 0u64;
    let mut hit_same_srv_uav = 0u64;
    let mut hit_cross_uav_uav = 0u64;
    let mut hit_cross_uav_srv = 0u64;

    if let Some(cl) = st.lists.get(&cl_id) {
        if cl.enc_open {
            match uavs {
                Some(cur_uavs) if !cur_uavs.is_empty() => {
                    let mut saw_exact = false;
                    for &r in cur_uavs {
                        if r == 0 {
                            continue;
                        }
                        if let Some(prev) = cl.enc_uav_writers.get(&r) {
                            saw_exact = true;
                            hit_same_uav_uav += 1;
                            hits.push(("same_enc_uav_uav", prev.clone(), r));
                        }
                        if let Some(prev) = cl.enc_readers.get(&r) {
                            hit_same_srv_uav += 1;
                            hits.push(("same_enc_srv_uav", prev.clone(), r));
                        }
                    }
                    if !saw_exact && cur_uav_cls != 0 {
                        if let Some(prev) = &cl.enc_uav_unknown_writer {
                            if (prev.uav_classes & cur_uav_cls) != 0 {
                                hit_same_uav_uav_unk += 1;
                                hits.push(("same_enc_uav_uav_unknown", prev.clone(), 0));
                            }
                        }
                    }
                }
                None if cur_uav_cls != 0 => {
                    let prev_opt = cl.enc_uav_unknown_writer.as_ref().or_else(|| {
                        cl.enc_uav_writers
                            .values()
                            .find(|p| (p.uav_classes & cur_uav_cls) != 0)
                    });
                    if let Some(prev) = prev_opt {
                        hit_same_uav_uav_unk += 1;
                        hits.push(("same_enc_uav_uav_unknown", prev.clone(), 0));
                    }
                }
                _ => {}
            }
            if read_classes != 0 {
                if let Some(cur_reads) = reads {
                    for &r in cur_reads {
                        if r != 0 {
                            if let Some(prev) = cl.enc_uav_writers.get(&r) {
                                hit_same_uav_srv += 1;
                                hits.push(("same_enc_uav_srv", prev.clone(), r));
                            }
                        }
                    }
                }
            }
        }
        // Cross-encoder same-CL check: catches UAV writers whose command list never
        // received an explicit D3D12 UAV or UAV->* transition barrier before reuse.
        if let Some(cur_uavs) = uavs {
            for &r in cur_uavs {
                if r != 0 && !cl.enc_uav_writers.contains_key(&r) {
                    if let Some(prev) = cl.cl_unbarriered_uav_writers.get(&r) {
                        hit_cross_uav_uav += 1;
                        hits.push(("cross_enc_uav_uav", prev.clone(), r));
                    }
                }
            }
        }
        if let Some(cur_reads) = reads {
            for &r in cur_reads {
                if r != 0 && !cl.enc_uav_writers.contains_key(&r) {
                    if let Some(prev) = cl.cl_unbarriered_uav_writers.get(&r) {
                        hit_cross_uav_srv += 1;
                        hits.push(("cross_enc_uav_srv", prev.clone(), r));
                    }
                }
            }
        }
    }

    st.same_enc_uav_uav_exact += hit_same_uav_uav;
    st.same_enc_uav_uav_unknown += hit_same_uav_uav_unk;
    st.same_enc_uav_srv_exact += hit_same_uav_srv;
    st.same_enc_srv_uav_exact += hit_same_srv_uav;
    st.cross_enc_uav_uav_exact += hit_cross_uav_uav;
    st.cross_enc_uav_srv_exact += hit_cross_uav_srv;

    for (kind, prev, res_ptr) in hits {
        let tag = st.tags.get(&res_ptr).copied();
        st.record_hazard(kind, &prev, shader_name, shader_key, tag, cl_id, res_ptr);
    }

    st.push_trace(format!(
        "DISPATCH cl={cl_id:#x} {shader_name}({shader_key:016x}) uav={} read={}",
        uavs.map_or_else(|| "?".into(), |u| u.len().to_string()),
        reads.map_or_else(|| "?".into(), |r| r.len().to_string()),
    ));

    let cur_ref = ShaderRef {
        key: shader_key,
        name: shader_name.to_string(),
        uav_classes: cur_uav_cls,
    };
    let cl = st.lists.entry(cl_id).or_default();
    if cl.enc_open {
        match uavs {
            Some(cur_uavs) => {
                for &r in cur_uavs {
                    if r != 0 {
                        cl.enc_uav_writers.insert(r, cur_ref.clone());
                        cl.cl_unbarriered_uav_writers.insert(r, cur_ref.clone());
                    }
                }
            }
            None if cur_uav_cls != 0 => {
                cl.enc_uav_unknown_writer = Some(cur_ref.clone());
            }
            None => {}
        }
        if let Some(cur_reads) = reads {
            for &r in cur_reads {
                if r != 0 {
                    cl.enc_readers.insert(r, cur_ref.clone());
                }
            }
        }
    }
}

/// Called after DXGI present `#n` (1-based) from `gpunan::on_present`.
pub fn on_present(n: u64) {
    if let Some(target) = env_target_frame() {
        if n + 1 == target {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            if !st.env_fired {
                st.env_fired = true;
                STATE.store(ARMED, Ordering::Release);
            }
        }
    }
    let cur = STATE.load(Ordering::Acquire);
    if cur == IDLE {
        return;
    }
    if cur == ARMED {
        let log_path = env_log_path();
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.reset_frame(log_path.is_some());
        STATE.store(CAPTURING, Ordering::Release);
        log::info!(target: "d3d", "hazard_audit: START capturing frame #{}", n + 1);
        return;
    }
    if cur == CAPTURING {
        STATE.store(IDLE, Ordering::Release);
        let log_path = env_log_path();
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let summary = finish_locked(&mut st, n, log_path.clone());
        if let Some(ref lp) = log_path {
            let mut body = format_summary(&summary);
            body.push_str("\n--- trace ---\n");
            for line in &st.trace_lines {
                body.push_str(line);
                body.push('\n');
            }
            if st.trace_truncated {
                let _ = writeln!(body, "... truncated after {MAX_TRACE_LINES} lines ...");
            }
            if let Some(parent) = std::path::Path::new(lp)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
            {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = std::fs::write(lp, body) {
                log::warn!(target: "d3d", "hazard_audit: failed to write {lp}: {e}");
            }
        }
        let report = format_summary(&summary);
        for line in report.lines() {
            if summary.same_enc_uav_uav_exact > 0 || summary.same_enc_uav_srv_exact > 0 {
                log::warn!(target: "d3d", "hazard_audit: {line}");
            } else {
                log::info!(target: "d3d", "hazard_audit: {line}");
            }
        }
        st.lists.clear();
        st.open_splits.clear();
        st.tags.clear();
        st.hazards.clear();
        st.trace_lines.clear();
        st.last_summary = summary;
    }
}

fn finish_locked(
    st: &mut AuditState,
    frame: u64,
    log_path: Option<String>,
) -> HazardAuditSummary {
    let mut ranked: Vec<(&HazardKey, u64)> = st.hazards.iter().map(|(k, &v)| (k, v)).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let top_hazards = ranked
        .into_iter()
        .take(MAX_HAZARD_SAMPLES)
        .map(|(k, count)| {
            format!(
                "{} x{}: {} -> {} [{}:{}]",
                k.kind, count, k.producer, k.consumer, k.dim, k.format
            )
        })
        .collect();
    HazardAuditSummary {
        captured: true,
        frame,
        implicit_uav_barrier_enabled: st.implicit_uav_barrier_enabled,
        dispatches: st.dispatches,
        compute_encoders: st.compute_encoders,
        encoder_barriers: st.encoder_barriers,
        d3d_barrier_items: st.d3d_barrier_items,
        same_enc_uav_uav_exact: st.same_enc_uav_uav_exact,
        same_enc_uav_uav_unknown: st.same_enc_uav_uav_unknown,
        same_enc_uav_srv_exact: st.same_enc_uav_srv_exact,
        same_enc_srv_uav_exact: st.same_enc_srv_uav_exact,
        cross_enc_uav_uav_exact: st.cross_enc_uav_uav_exact,
        cross_enc_uav_srv_exact: st.cross_enc_uav_srv_exact,
        redundant_transitions: st.redundant_transitions,
        uav_to_uav_transitions: st.uav_to_uav_transitions,
        duplicate_batch_barriers: st.duplicate_batch_barriers,
        global_uav_barriers: st.global_uav_barriers,
        unmatched_split_begins: st.open_splits.len() as u64,
        unmatched_split_ends: st.unmatched_split_ends,
        narrow_float_uav_or_rt_transitions: st.narrow_float_uav_or_rt_transitions,
        top_hazards,
        log_path,
    }
}

fn format_summary(s: &HazardAuditSummary) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "frame #{} DONE: dispatches={} compute_encoders={} enc_barriers={} d3d_barriers={} implicit_uav_barrier={}",
        s.frame,
        s.dispatches,
        s.compute_encoders,
        s.encoder_barriers,
        s.d3d_barrier_items,
        s.implicit_uav_barrier_enabled,
    );
    let _ = writeln!(
        out,
        "same_enc: uav_uav_exact={} uav_uav_unknown={} uav_srv_exact={} srv_uav_exact={} | cross_enc_no_d3d_uav_bar: uav_uav={} uav_srv={}",
        s.same_enc_uav_uav_exact,
        s.same_enc_uav_uav_unknown,
        s.same_enc_uav_srv_exact,
        s.same_enc_srv_uav_exact,
        s.cross_enc_uav_uav_exact,
        s.cross_enc_uav_srv_exact,
    );
    let _ = writeln!(
        out,
        "barriers: redundant={} uav_to_uav_t={} dup_batch={} global_uav={} unmatched_split=({} begin, {} end) narrow_float_rt_or_uav={}",
        s.redundant_transitions,
        s.uav_to_uav_transitions,
        s.duplicate_batch_barriers,
        s.global_uav_barriers,
        s.unmatched_split_begins,
        s.unmatched_split_ends,
        s.narrow_float_uav_or_rt_transitions,
    );
    for h in &s.top_hazards {
        let _ = writeln!(out, "  {h}");
    }
    if s.same_enc_uav_uav_exact > 0 && !s.implicit_uav_barrier_enabled {
        let _ = writeln!(
            out,
            "  hint: set PORT_CS_IMPLICIT_UAV_BARRIER = true in game.toml [knobs] to serialize overlapping intra-encoder UAV dispatches"
        );
    }
    if let Some(ref lp) = s.log_path {
        let _ = writeln!(out, "  trace written to {lp}");
    }
    out
}

/// Return the summary of the last completed hazard-audit frame (or `captured: false`).
pub fn last_summary() -> HazardAuditSummary {
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_summary
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_tag(ptr: usize, dim: u32, fmt: &'static str, narrow: bool) -> ResourceTag {
        ResourceTag {
            ptr,
            dim,
            format_name: fmt,
            is_narrow_float: narrow,
        }
    }

    #[test]
    fn detects_same_encoder_uav_and_raw_hazards_and_clears_on_barrier() {
        let mut st = AuditState::default();
        st.reset_frame(true);
        let cl = 0x1000usize;
        let tex_a = 0x2000usize;
        let tex_b = 0x3000usize;
        st.tags.insert(tex_a, fake_tag(tex_a, 4, "RG11B10F", true));
        st.tags.insert(tex_b, fake_tag(tex_b, 3, "RGBA16F", true));

        let entry = st.lists.entry(cl).or_default();
        entry.enc_open = true;
        st.compute_encoders = 1;

        // Producer writes tex_a.
        on_compute_dispatch_locked(
            &mut st,
            cl,
            0xaa,
            "CS_Copy",
            Some(&[tex_a]),
            Some(&[]),
            READS_TEX,
            0,
            false,
        );
        // Disjoint write to tex_b -> zero hazards.
        on_compute_dispatch_locked(
            &mut st,
            cl,
            0xbb,
            "CS_Other",
            Some(&[tex_b]),
            Some(&[]),
            READS_TEX,
            0,
            false,
        );
        assert_eq!(st.same_enc_uav_uav_exact, 0);

        // Overlapping UAV write to tex_a without encoder barrier -> same_enc_uav_uav!
        on_compute_dispatch_locked(
            &mut st,
            cl,
            0xcc,
            "CS_Integrate",
            Some(&[tex_a]),
            Some(&[tex_b]),
            READS_TEX,
            READS_TEX,
            false,
        );
        assert_eq!(st.same_enc_uav_uav_exact, 1);
        assert_eq!(st.same_enc_uav_srv_exact, 1);

        // Encoder Dispatch->Dispatch barrier (Device visibility) clears both
        // same-encoder and pending command-list UAV history (no bogus cross_enc).
        on_compute_encoder_barrier_locked(&mut st, cl, MTLStages::Dispatch, MTLStages::Dispatch);
        on_compute_dispatch_locked(
            &mut st,
            cl,
            0xdd,
            "CS_AfterBar",
            Some(&[tex_a]),
            Some(&[]),
            READS_TEX,
            0,
            false,
        );
        assert_eq!(st.same_enc_uav_uav_exact, 1);
        assert_eq!(st.cross_enc_uav_uav_exact, 0);

        // Closing and reopening a compute encoder with no D3D12 or encoder barrier
        // leaves `cl_unbarriered_uav_writers` intact and flags a true cross-encoder hit.
        {
            let entry = st.lists.get_mut(&cl).unwrap();
            entry.enc_open = false;
            entry.clear_encoder_dispatch_deps();
            entry.enc_open = true;
        }
        st.compute_encoders += 1;
        on_compute_dispatch_locked(
            &mut st,
            cl,
            0xee,
            "CS_NextEnc",
            Some(&[tex_a]),
            Some(&[]),
            READS_TEX,
            0,
            false,
        );
        assert_eq!(st.same_enc_uav_uav_exact, 1);
        assert_eq!(st.cross_enc_uav_uav_exact, 1);

        let summary = finish_locked(&mut st, 42, None);
        assert!(summary.captured);
        assert_eq!(summary.frame, 42);
        assert!(summary.top_hazards.iter().any(|h| h.contains("CS_Copy")));
        assert!(format_summary(&summary).contains("PORT_CS_IMPLICIT_UAV_BARRIER"));
    }

    #[test]
    fn normalizes_hex_addresses_and_hashes() {
        let a = normalize_failure_message("link PSO 0x123456789abc for 0123456789abcdef0123456789abcdef failed\nsecond");
        let b = normalize_failure_message("link PSO 0xdeadbeefcafe for fedcba9876543210fedcba9876543210 failed");
        assert_eq!(a, b);
        assert!(a.contains("0x<hex>") && a.contains("<hash>"));
    }
}
