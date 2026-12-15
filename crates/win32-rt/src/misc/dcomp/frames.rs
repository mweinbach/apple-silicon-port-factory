//! Guest-local DirectComposition committed-frame history and statistics.
//!
//! Shared between `dcomp.dll` (`IDCompositionDevice::Commit`) and `win32u.dll`
//! (`NtDCompositionGetFrameId`, `NtDCompositionGetFrameStatistics`,
//! `NtDCompositionGetStatistics`, `NtDCompositionGetTargetStatistics`).
//!
//! Binary struct layouts follow Windows SDK `<dcomptypes.h>` / `<dcomp.h>` and
//! System Informer `phnt/include/ntuser.h` native/WoW64 size checks:
//! - `COMPOSITION_FRAME_STATS`: 24 bytes
//! - `COMPOSITION_TARGET_ID`: 28 bytes
//! - `COMPOSITION_STATS`: 24 bytes
//! - `COMPOSITION_TARGET_STATS`: 72 bytes
//! - `DCOMPOSITION_FRAME_STATISTICS`: 40 bytes

use super::{primary_refresh_hz, qpc_freq, qpc_now, DCOMPOSITION_FRAME_STATISTICS, DXGI_RATIONAL};
use crate::dxgi::adapter;
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

pub(crate) const COMPOSITION_FRAME_ID_CREATED: i32 = 0;
pub(crate) const COMPOSITION_FRAME_ID_CONFIRMED: i32 = 1;
pub(crate) const COMPOSITION_FRAME_ID_COMPLETED: i32 = 2;

pub(crate) const COMPOSITION_STATS_MAX_TARGETS: u32 = 256;

pub(super) const D3D_FEATURE_LEVEL_11_0: u32 = 0xb000;
pub(super) const D3D_FEATURE_LEVEL_12_0: u32 = 0xc000;

// win32kbase 26100.863 11beb5: initial low-feature software fallback.
// dwmcore 26100.1000 2002e4: min/max FL, effects flags, VBlank boost.
pub(in crate::misc) const INITIAL_CAPS: [u32; 5] = [0x9100, 0x9100, 1, 0, 0];
pub(in crate::misc) const LOCAL_CAPS: [u32; 5] =
    [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_12_0, 0, 1, 0];

const MAX_RETAINED_FRAMES: usize = 64;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompositionFrameStats {
    pub start_time: u64,
    pub target_time: u64,
    pub frame_period: u64,
}
const _: () = assert!(std::mem::size_of::<CompositionFrameStats>() == 24);

impl CompositionFrameStats {
    pub(crate) fn to_le_bytes(self) -> [u8; 24] {
        let mut out = [0u8; 24];
        out[0..8].copy_from_slice(&self.start_time.to_le_bytes());
        out[8..16].copy_from_slice(&self.target_time.to_le_bytes());
        out[16..24].copy_from_slice(&self.frame_period.to_le_bytes());
        out
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CompositionTargetId {
    pub display_adapter_luid_low: u32,
    pub display_adapter_luid_high: i32,
    pub render_adapter_luid_low: u32,
    pub render_adapter_luid_high: i32,
    pub vid_pn_source_id: u32,
    pub vid_pn_target_id: u32,
    pub unique_id: u32,
}
const _: () = assert!(std::mem::size_of::<CompositionTargetId>() == 28);

impl CompositionTargetId {
    pub(crate) fn to_le_bytes(self) -> [u8; 28] {
        let mut out = [0u8; 28];
        out[0..4].copy_from_slice(&self.display_adapter_luid_low.to_le_bytes());
        out[4..8].copy_from_slice(&self.display_adapter_luid_high.to_le_bytes());
        out[8..12].copy_from_slice(&self.render_adapter_luid_low.to_le_bytes());
        out[12..16].copy_from_slice(&self.render_adapter_luid_high.to_le_bytes());
        out[16..20].copy_from_slice(&self.vid_pn_source_id.to_le_bytes());
        out[20..24].copy_from_slice(&self.vid_pn_target_id.to_le_bytes());
        out[24..28].copy_from_slice(&self.unique_id.to_le_bytes());
        out
    }

    pub(crate) fn from_le_bytes(bytes: &[u8; 28]) -> Self {
        Self {
            display_adapter_luid_low: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            display_adapter_luid_high: i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            render_adapter_luid_low: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            render_adapter_luid_high: i32::from_le_bytes([
                bytes[12], bytes[13], bytes[14], bytes[15],
            ]),
            vid_pn_source_id: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            vid_pn_target_id: u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
            unique_id: u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompositionStats {
    pub present_count: u32,
    pub refresh_count: u32,
    pub virtual_refresh_count: u32,
    pub _pad: u32,
    pub time: u64,
}
const _: () = assert!(std::mem::size_of::<CompositionStats>() == 24);

impl CompositionStats {
    fn write_le_bytes(self, dst: &mut [u8]) {
        dst[0..4].copy_from_slice(&self.present_count.to_le_bytes());
        dst[4..8].copy_from_slice(&self.refresh_count.to_le_bytes());
        dst[8..12].copy_from_slice(&self.virtual_refresh_count.to_le_bytes());
        dst[12..16].copy_from_slice(&0u32.to_le_bytes());
        dst[16..24].copy_from_slice(&self.time.to_le_bytes());
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompositionTargetStats {
    pub outstanding_presents: u32,
    pub _pad: u32,
    pub present_time: u64,
    pub vblank_duration: u64,
    pub presented_stats: CompositionStats,
    pub completed_stats: CompositionStats,
}
const _: () = assert!(std::mem::size_of::<CompositionTargetStats>() == 72);

impl CompositionTargetStats {
    pub(crate) fn to_le_bytes(self) -> [u8; 72] {
        let mut out = [0u8; 72];
        out[0..4].copy_from_slice(&self.outstanding_presents.to_le_bytes());
        out[4..8].copy_from_slice(&0u32.to_le_bytes());
        out[8..16].copy_from_slice(&self.present_time.to_le_bytes());
        out[16..24].copy_from_slice(&self.vblank_duration.to_le_bytes());
        self.presented_stats.write_le_bytes(&mut out[24..48]);
        self.completed_stats.write_le_bytes(&mut out[48..72]);
        out
    }
}

pub(crate) fn dcomp_frame_stats_to_le_bytes(stats: DCOMPOSITION_FRAME_STATISTICS) -> [u8; 40] {
    let mut out = [0u8; 40];
    out[0..8].copy_from_slice(&stats.last_frame_time.to_le_bytes());
    out[8..12].copy_from_slice(&stats.current_composition_rate.numerator.to_le_bytes());
    out[12..16].copy_from_slice(&stats.current_composition_rate.denominator.to_le_bytes());
    out[16..24].copy_from_slice(&stats.current_time.to_le_bytes());
    out[24..32].copy_from_slice(&stats.time_frequency.to_le_bytes());
    out[32..40].copy_from_slice(&stats.next_estimated_frame_time.to_le_bytes());
    out
}

struct FrameRecord {
    id: u64,
    stats: CompositionFrameStats,
    targets: Vec<(CompositionTargetId, CompositionTargetStats)>,
}

#[derive(Default)]
struct FrameHistory {
    next_id: u64,
    completed: u64,
    // The most recent BeginFrame supplies clock data before it is confirmed.
    clock: Option<(i64, i64, [u32; 5])>,
    last_commit_qpc: i64,
    target_presents: HashMap<CompositionTargetId, u32>,
    frames: VecDeque<FrameRecord>,
}

static HISTORY: LazyLock<Mutex<FrameHistory>> = LazyLock::new(Default::default);

impl FrameHistory {
    fn record(&mut self, frame: FrameRecord) {
        // Both local graph commits and explicit zero-target confirmations
        // complete synchronously. A late confirmation cannot rewind the clock.
        self.completed = self.completed.max(frame.id);
        if self.frames.len() >= MAX_RETAINED_FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back(frame);
    }
}

/// Caller holds the explicit connection lock. Publish the ID under the same
/// history lock used by device commits; failed copyout consumes no ID.
pub(in crate::misc) fn begin_empty_frame(
    target: i64,
    period: i64,
    caps: [u32; 5],
    publish: impl FnOnce(u64) -> bool,
) -> Option<u64> {
    let mut history = crate::thread::defer_lock(&HISTORY);
    let id = history.next_id.wrapping_add(1).max(1);
    if !publish(id) {
        return None;
    }
    history.next_id = id;
    history.clock = Some((target, period, caps));
    Some(id)
}

pub(in crate::misc) fn confirm_empty_frame(id: u64, stats: CompositionFrameStats) {
    crate::thread::defer_lock(&HISTORY).record(FrameRecord {
        id,
        stats,
        targets: Vec::new(),
    });
}

pub(super) fn record_commit_frame(
    commit_qpc: i64,
    target_hwnds: &[usize],
    responses: Option<crate::misc::win32u::CompositionResponses>,
) -> u64 {
    let freq = qpc_freq();
    let hz = primary_refresh_hz();
    let frame_period = ((freq / hz as i64).max(1)) as u64;
    let start_time = commit_qpc.max(0) as u64;
    let target_time = start_time.saturating_add(frame_period);
    let luid = adapter::adapter_luid();
    let luid_low = luid as u32;
    let luid_high = (luid >> 32) as i32;
    let refresh_count = (start_time / frame_period) as u32;

    let mut history = crate::thread::defer_lock(&HISTORY);
    history.next_id = history.next_id.wrapping_add(1).max(1);
    let id = history.next_id;
    history.last_commit_qpc = commit_qpc;
    history.clock = Some((commit_qpc, frame_period as i64, LOCAL_CAPS));

    let mut targets = Vec::with_capacity(target_hwnds.len().min(COMPOSITION_STATS_MAX_TARGETS as usize));
    for &hwnd in target_hwnds {
        if hwnd == 0 || targets.len() >= COMPOSITION_STATS_MAX_TARGETS as usize {
            continue;
        }
        let unique_id = (hwnd as u32).max(1);
        let tid = CompositionTargetId {
            display_adapter_luid_low: luid_low,
            display_adapter_luid_high: luid_high,
            render_adapter_luid_low: luid_low,
            render_adapter_luid_high: luid_high,
            vid_pn_source_id: 0,
            vid_pn_target_id: 0,
            unique_id,
        };
        if targets.iter().any(|(existing, _)| *existing == tid) {
            continue;
        }
        let present_count = {
            let entry = history.target_presents.entry(tid).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        };
        let stage = CompositionStats {
            present_count,
            refresh_count,
            virtual_refresh_count: refresh_count,
            _pad: 0,
            time: start_time,
        };
        let tstats = CompositionTargetStats {
            outstanding_presents: 0,
            _pad: 0,
            present_time: start_time,
            vblank_duration: frame_period,
            presented_stats: stage,
            completed_stats: stage,
        };
        targets.push((tid, tstats));
    }

    history.record(FrameRecord {
        id,
        stats: CompositionFrameStats {
            start_time,
            target_time,
            frame_period,
        },
        targets,
    });
    // Serialize response advancement and confirmation with frame ID assignment.
    // Different devices may commit concurrently. Only advance on successful frames.
    if let Some(responses) = responses {
        responses.complete();
    }
    // Take the channel lock second. No callbacks run under either lock.
    crate::misc::win32u::confirm_channel_batches(id);
    id
}

pub(crate) fn latest_frame_id(frame_id_type: i32) -> Option<u64> {
    match frame_id_type {
        COMPOSITION_FRAME_ID_CREATED => Some(crate::thread::defer_lock(&HISTORY).next_id),
        COMPOSITION_FRAME_ID_CONFIRMED | COMPOSITION_FRAME_ID_COMPLETED => {
            Some(crate::thread::defer_lock(&HISTORY).completed)
        }
        _ => None,
    }
}

pub(crate) fn frame_statistics_snapshot() -> DCOMPOSITION_FRAME_STATISTICS {
    let freq = qpc_freq();
    let hz = primary_refresh_hz();
    let now = qpc_now();
    let last = HISTORY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_commit_qpc;
    let frame_ticks = (freq / hz as i64).max(1);
    DCOMPOSITION_FRAME_STATISTICS {
        last_frame_time: last,
        current_composition_rate: DXGI_RATIONAL {
            numerator: hz,
            denominator: 1,
        },
        current_time: now,
        time_frequency: freq,
        next_estimated_frame_time: now.saturating_add(frame_ticks),
    }
}

/// win32kbase 26100.863 fd786..fd80e. The syscall returns a QPC ratio
/// and predicts the second boundary after now, relative to the last frame.
pub(crate) fn kernel_frame_statistics() -> ([u8; 40], [u8; 20]) {
    let freq = qpc_freq();
    let nominal = (freq / i64::from(primary_refresh_hz())).max(1);
    let (last, period, caps) = crate::thread::defer_lock(&HISTORY)
        .clock
        .unwrap_or((0, nominal, INITIAL_CAPS));
    let now = qpc_now();
    let periods = if now < last {
        1
    } else {
        ((now - last) / period).saturating_add(2)
    };
    let stats = DCOMPOSITION_FRAME_STATISTICS {
        last_frame_time: last,
        current_composition_rate: DXGI_RATIONAL {
            numerator: freq as u32,
            denominator: period as u32,
        },
        current_time: now,
        time_frequency: freq,
        next_estimated_frame_time: last.saturating_add(periods.saturating_mul(period)),
    };
    let mut bytes = [0; 20];
    for (field, value) in bytes.chunks_exact_mut(4).zip(caps) {
        field.copy_from_slice(&value.to_le_bytes());
    }
    (dcomp_frame_stats_to_le_bytes(stats), bytes)
}

pub(crate) fn query_statistics(
    frame_id: u64,
) -> Option<(CompositionFrameStats, Vec<CompositionTargetId>)> {
    if frame_id == 0 {
        return None;
    }
    let history = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    let record = history.frames.iter().rev().find(|f| f.id == frame_id)?;
    let target_ids = record.targets.iter().map(|(tid, _)| *tid).collect();
    Some((record.stats, target_ids))
}

pub(crate) fn query_target_statistics(
    frame_id: u64,
    target_id: CompositionTargetId,
) -> Option<CompositionTargetStats> {
    if frame_id == 0 {
        return None;
    }
    let history = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    let record = history.frames.iter().rev().find(|f| f.id == frame_id)?;
    record
        .targets
        .iter()
        .find(|(tid, _)| *tid == target_id)
        .map(|(_, stats)| *stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_frame_records_stats_targets_and_present_counts() {
        let hwnd = 0x55aausize;
        let f1 = record_commit_frame(1_000_000, &[hwnd, hwnd], None);
        assert!(f1 > 0);
        assert_eq!(latest_frame_id(COMPOSITION_FRAME_ID_CREATED), Some(f1));
        assert_eq!(latest_frame_id(COMPOSITION_FRAME_ID_CONFIRMED), Some(f1));
        assert_eq!(latest_frame_id(COMPOSITION_FRAME_ID_COMPLETED), Some(f1));
        assert_eq!(latest_frame_id(3), None);

        let (stats1, tids1) = query_statistics(f1).expect("frame 1 recorded");
        assert_eq!(stats1.start_time, 1_000_000);
        assert!(stats1.frame_period > 0);
        assert_eq!(stats1.target_time, stats1.start_time + stats1.frame_period);
        assert_eq!(tids1.len(), 1);
        assert_eq!(tids1[0].unique_id, hwnd as u32);

        let ts1 = query_target_statistics(f1, tids1[0]).expect("target 1 stats");
        assert_eq!(ts1.present_time, 1_000_000);
        assert_eq!(ts1.vblank_duration, stats1.frame_period);
        assert!(ts1.presented_stats.present_count >= 1);
        assert_eq!(ts1.completed_stats, ts1.presented_stats);

        let f2 = record_commit_frame(2_000_000, &[hwnd], None);
        assert!(f2 > f1);
        let ts2 = query_target_statistics(f2, tids1[0]).expect("target 2 stats");
        assert_eq!(
            ts2.presented_stats.present_count,
            ts1.presented_stats.present_count + 1
        );

        let mut wrong = tids1[0];
        wrong.unique_id ^= 0x1111;
        assert!(query_target_statistics(f2, wrong).is_none());
        assert!(query_statistics(0).is_none());
    }
}
