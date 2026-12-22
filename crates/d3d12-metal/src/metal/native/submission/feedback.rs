//! One logical recording can run as a native prefix followed by pairs of
//! companion MetalFX and native continuation commits. Credit its writes only
//! after success from each actual commit, in addition to the ordered reports.
//! Missing, failed, or duplicate callbacks cannot stand in for another part.

use super::{recording, MtlCommandBuffer, RECORDINGS};
use crate::metal::native::ConfirmedWrites;
use objc2::DefinedClass;
use std::sync::{atomic::Ordering, Arc, Mutex};

#[derive(Clone)]
pub(crate) struct WriteFeedback {
    writes: Option<Arc<ConfirmedWrites>>,
    depth: Option<Arc<super::depth::Delivery>>,
    trace: Option<Arc<crate::metal::recipe_trace::Completion>>,
    part: Option<(Arc<Mutex<Parts>>, usize)>,
}

impl WriteFeedback {
    pub(in crate::metal) fn committing(&self, buffers: usize) {
        if let Some(trace) = &self.trace {
            trace.committing(self.part.as_ref().map_or(0, |(_, index)| *index), buffers);
        }
    }

    pub(in crate::metal) fn completed(&self, success: bool) {
        let result = match &self.part {
            None => Some(success),
            Some((parts, i)) => parts.lock().unwrap().record(*i, success),
        };
        if let (Some(success), Some(writes)) = (result, &self.writes) {
            writes.completed(success);
        }
        if let Some(depth) = &self.depth {
            depth.received(result);
        }
        if let (Some(trace), Some(success)) = (&self.trace, result) {
            trace.completed(success);
        }
    }
}

// A coalesced commit can cover several ordinary recordings. The prefix
// of a split recording gets its separate vote from split_feedback.
pub(in crate::metal) fn write_feedback(cbs: &[&MtlCommandBuffer]) -> Vec<WriteFeedback> {
    if RECORDINGS.load(Ordering::Acquire) == 0 {
        return Vec::new();
    }
    cbs.iter()
        .filter_map(|cb| {
            let r = recording(cb)?;
            let r = r.ivars();
            if r.plan.temporal_passes != 0 {
                if let Some(v) = r.depth.get() {
                    v.finish(false);
                }
                return None;
            }
            let writes = r.writes.get().cloned();
            let depth = r.depth.get().map(|v| v.delivery());
            let trace = r.trace.get().cloned();
            if writes.is_none() && depth.is_none() && trace.is_none() {
                return None;
            }
            Some(WriteFeedback {
                writes,
                depth,
                trace,
                part: None,
            })
        })
        .collect()
}

pub(in crate::metal) fn split_feedback(
    cb: &MtlCommandBuffer,
    passes: usize,
) -> Option<impl Iterator<Item = WriteFeedback> + use<>> {
    let r = recording(cb)?;
    let r = r.ivars();
    let writes = r.writes.get().cloned();
    let depth = r.depth.get().cloned();
    let trace = r.trace.get().cloned();
    if writes.is_none() && depth.is_none() && trace.is_none() {
        return None;
    }
    let Some(parts) = Parts::new(r.plan.temporal_passes, passes) else {
        if let Some(v) = depth {
            v.finish(false);
        }
        return None;
    };
    let count = parts.seen.len();
    let parts = Arc::new(Mutex::new(parts));
    Some((0..count).map(move |i| WriteFeedback {
        writes: writes.clone(),
        depth: depth.as_ref().map(|v| v.delivery()),
        trace: trace.clone(),
        part: Some((parts.clone(), i)),
    }))
}

struct Parts {
    seen: Vec<bool>,
    remaining: usize,
}

impl Parts {
    fn new(recorded: usize, actual: usize) -> Option<Self> {
        if actual == 0 || actual != recorded {
            return None;
        }
        let remaining = actual.checked_mul(2)?.checked_add(1)?;
        Some(Self {
            seen: vec![false; remaining],
            remaining,
        })
    }

    fn record(&mut self, i: usize, success: bool) -> Option<bool> {
        if self.remaining == 0 {
            return None;
        }
        if !success || i >= self.seen.len() {
            self.remaining = 0;
            return Some(false);
        }
        if !self.seen[i] {
            self.seen[i] = true;
            self.remaining -= 1;
        }
        (self.remaining == 0).then_some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_actual_prefix_companion_and_continuation_must_succeed() {
        for (expected, actual) in [
            (0, 0),
            (0, 1),
            (1, 0),
            (2, 1),
            (1, 2),
            (usize::MAX, usize::MAX),
        ] {
            assert!(Parts::new(expected, actual).is_none());
        }
        for last in 0..5 {
            for success in [false, true] {
                let mut parts = Parts::new(2, 2).unwrap();
                for i in (0..5).rev().filter(|i| *i != last) {
                    assert_eq!(parts.record(i, true), None);
                    assert_eq!(parts.record(i, true), None);
                }
                assert_eq!(parts.record(last, success), Some(success));
                assert_eq!(parts.record(last, true), None);
            }
            let mut parts = Parts::new(2, 2).unwrap();
            assert_eq!(parts.record(last, false), Some(false));
            for i in 0..5 {
                assert_eq!(parts.record(i, true), None);
            }
        }
    }
}
