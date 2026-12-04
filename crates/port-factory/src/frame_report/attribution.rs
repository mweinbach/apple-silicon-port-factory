//! The profiler has two independent meanings of "exclusive". A solo encoder has one
//! contributor. Its `excl` interval discounts overlap in submission order. Neither
//! measurement proves that the dispatch is on the frame's critical path.

use super::{array, field, number, optional};
use crate::json_output::{JsonObj, JsonValue as J};

pub(super) fn sum(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    a.zip(b).map(|(a, b)| a + b)
}

// frame_breakdown::fmt_f rounds each term to four decimals. Include a small margin
// for floating-point arithmetic when comparing two sums of rounded measurements.
pub(super) fn rounding_tolerance(terms: usize) -> f64 {
    terms as f64 * 0.000051
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Attribution {
    Exclusive,
    Mixed,
    Unattributed,
}

impl Attribution {
    pub fn name(self) -> &'static str {
        match self {
            Self::Exclusive => "exclusive",
            Self::Mixed => "mixed",
            Self::Unattributed => "unattributed",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Time {
    pub dur: Option<f64>,
    pub excl: Option<f64>,
}

impl Time {
    pub const ZERO: Self = Self { dur: Some(0.), excl: Some(0.) };
    const UNKNOWN: Self = Self { dur: None, excl: None };

    pub fn group(g: &J, timeline: bool) -> Self {
        if timeline {
            Self {
                dur: number(g, "dur_us").map(|v| v / 1000.),
                excl: number(g, "excl_us").map(|v| v / 1000.),
            }
        } else {
            Self { dur: number(g, "dur_ms"), excl: number(g, "excl_ms") }
        }
    }

    pub fn add(&mut self, other: Self) {
        self.dur = sum(self.dur, other.dur);
        self.excl = sum(self.excl, other.excl);
    }

    pub fn cost(self) -> (bool, f64) {
        (self.excl.is_some(), self.excl.or(self.dur).unwrap_or(0.))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Stats {
    pub solo: Time,
    pub mixed: Time,
    pub unattributed: Time,
    pub dispatches: Option<f64>,
    pub solo_dispatches: Option<f64>,
}

impl Stats {
    pub const ZERO: Self = Self {
        solo: Time::ZERO,
        mixed: Time::ZERO,
        unattributed: Time::ZERO,
        dispatches: Some(0.),
        solo_dispatches: Some(0.),
    };

    pub fn record(&mut self, attribution: Attribution, time: Time, dispatches: Option<f64>) {
        self.dispatches = sum(self.dispatches, dispatches);
        match attribution {
            Attribution::Exclusive => {
                self.solo.add(time);
                self.solo_dispatches = sum(self.solo_dispatches, dispatches);
            }
            Attribution::Mixed => self.mixed.add(time),
            Attribution::Unattributed => self.unattributed.add(time),
        }
    }

    // Whole-window rollups replace the visible group subset for a contributor. Solo
    // intervals and operation counts are disjoint across IDs. Mixed intervals can be
    // identical, disjoint or partially shared. Without the full grouping their union
    // is unknowable when multiple IDs for the same variant have nonzero mixed time.
    pub fn add_rollup(&mut self, c: &J, matched: bool) {
        let solo = Time { dur: number(c, "exclusive_dur_ms"), excl: number(c, "exclusive_excl_ms") };
        let mixed = Time { dur: number(c, "mixed_encoder_dur_ms"), excl: number(c, "mixed_encoder_excl_ms") };
        if matched {
            self.solo.add(solo);
            self.solo_dispatches = sum(self.solo_dispatches, number(c, "exclusive_dispatches_per_frame"));
        } else {
            self.unattributed.add(solo);
        }
        let dispatches = number(c, "total_dispatches_per_frame").or_else(|| {
            sum(number(c, "exclusive_dispatches_per_frame"), number(c, "mixed_dispatches_per_frame"))
        });
        self.dispatches = sum(self.dispatches, dispatches);
        if self.mixed.dur != Some(0.) && mixed.dur != Some(0.) {
            self.mixed = Time::UNKNOWN;
        } else {
            self.mixed.add(mixed);
        }
    }

    pub fn json(stats: Option<Self>) -> JsonObj {
        let s = stats.unwrap_or(Self {
            solo: Time::UNKNOWN,
            mixed: Time::UNKNOWN,
            unattributed: Time::UNKNOWN,
            dispatches: None,
            solo_dispatches: None,
        });
        JsonObj::new()
            .val("exclusive_dur_ms", optional(s.solo.dur))
            .val("exclusive_excl_ms", optional(s.solo.excl))
            .val("mixed_encoder_dur_ms", optional(s.mixed.dur))
            .val("mixed_encoder_excl_ms", optional(s.mixed.excl))
            .val("unattributed_dur_ms", optional(s.unattributed.dur))
            .val("unattributed_excl_ms", optional(s.unattributed.excl))
            .val("dispatches_per_frame", optional(s.dispatches))
            .val("exclusive_dispatches_per_frame", optional(s.solo_dispatches))
    }
}

/// A dropped contributor must never turn a mixed or partially identified encoder into a
/// solo measurement. Window op counts are per encoder and rounded individually to 4 places.
pub(super) fn incomplete(g: &J, timeline: bool) -> Option<&'static str> {
    let cs = array(g, "contributors");
    if cs.is_empty() {
        return Some("no_contributors");
    }
    if g.get("contributor_count").is_some_and(|v| v.as_u64() != Some(cs.len() as u64))
        || (declared_mixed(g) && cs.len() < 2)
        || g.get("mixed").is_some_and(|v| v.as_bool() != Some(cs.len() > 1))
        || g.get("attribution").is_some_and(|v| match v.as_str() {
            Some("exclusive" | "per_operation_split") => cs.len() != 1,
            Some("mixed_encoder") => cs.len() < 2,
            _ => true,
        })
    {
        return Some("incomplete_contributor_list");
    }
    let mut observed = false;
    for op in ["dispatches", "draws", "icb"] {
        if g.get(op).is_none() && cs.iter().all(|c| c.get(op).is_none()) {
            continue;
        }
        let Some(expected) = number(g, op) else { return Some("incomplete_operation_counts") };
        let actual = cs.iter().try_fold(0., |n, c| Some(n + number(c, op)?));
        let tolerance = if timeline { 0. } else { rounding_tolerance(1 + cs.len()) };
        if !actual.is_some_and(|n| (n - expected).abs() <= tolerance) {
            return Some("incomplete_operation_counts");
        }
        observed = true;
    }
    (!observed).then_some("incomplete_operation_counts")
}

pub(super) fn declared_mixed(g: &J) -> bool {
    field(g, "mixed").as_bool() == Some(true)
        || field(g, "attribution").as_str() == Some("mixed_encoder")
        || field(g, "contributor_count").as_u64().is_some_and(|n| n > 1)
}

pub(super) fn dispatches(c: &J, g: &J, timeline: bool) -> Option<f64> {
    if timeline {
        number(c, "dispatches")
    } else {
        number(c, "dispatches_per_frame")
            .or_else(|| Some(number(c, "dispatches")? * number(g, "count_per_frame")?))
    }
}
