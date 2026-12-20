//! A D3D resource can pass through a state without any commands using it.
//! Metal barriers order work. Waiting on the intermediate stage therefore
//! need not wait on the original writer or reader (MTL4CommandEncoder.h,
//! barrierAfterEncoderStages:beforeEncoderStages:visibilityOptions:).
use super::state::{Barrier, D3D12_READ_ONLY_MASK};
use crate::metal::resource::U64MixHasher;
use std::collections::HashMap;
use std::hash::BuildHasherDefault;

struct Source {
    state: u32,
    /// Destination state bits which can still conflict with this access.
    remaining: u32,
    previous: Option<usize>,
}

impl Source {
    fn conflicts(state: u32, inherited_write: bool) -> u32 {
        if !inherited_write && state != 0 && state & !D3D12_READ_ONLY_MASK == 0 {
            !D3D12_READ_ONLY_MASK
        } else {
            u32::MAX
        }
    }

    fn forward(&self, edges: &mut Vec<Barrier>, r: usize, from: u32, to: u32) {
        // The ordinary barrier already handles its own source. Preserve
        // typed accesses for the planner's resource, subrange and stage tests.
        if self.state == from || self.remaining == 0 {
            return;
        }
        let missing = self.remaining & to;
        if to == 0 || missing != 0 {
            edges.push(Barrier::Transition(r, self.state, missing));
        }
    }
}

/// Ordinary transitions here lack a subresource index. Keep all possible
/// sources on a resource, even if consecutive transitions name different
/// states. The renderer orders the named accesses resource-wide. Retain
/// space across list resets and avoid allocating a vector per resource.
#[derive(Default)]
pub(super) struct TransitionHistory {
    latest: HashMap<usize, usize, BuildHasherDefault<U64MixHasher>>,
    // Avoid a second hash lookup for every named resource.
    wildcard: Option<usize>,
    sources: Vec<Source>,
    pub(super) edges: Vec<Barrier>,
}

impl TransitionHistory {
    pub(super) fn clear(&mut self) {
        self.latest.clear();
        self.wildcard = None;
        self.sources.clear();
        self.edges.clear();
    }

    pub(super) fn transition(&mut self, r: usize, from: u32, to: u32, inherited_write: bool) {
        if from == to {
            return;
        }
        // Zero is an unknown resource. It may overlap any named source.
        // A wait on one named resource cannot retire a wildcard.
        let previous = if r == 0 {
            for source in &self.sources {
                source.forward(&mut self.edges, r, from, to);
            }
            self.wildcard
        } else {
            let mut wildcard = self.wildcard;
            while let Some(i) = wildcard {
                let source = &self.sources[i];
                source.forward(&mut self.edges, r, from, to);
                wildcard = source.previous;
            }
            self.latest.get(&r).copied()
        };

        // Targeting COMMON orders every stage. Otherwise only retire the
        // destinations covered by the direct dependency. Leaving a state
        // again means there may have been new accesses in that state.
        let uncovered = if to == 0 { 0 } else { !to };
        let mut cursor = previous;
        let mut found = false;
        while let Some(i) = cursor {
            let source = &mut self.sources[i];
            if source.state == from {
                source.remaining = Source::conflicts(from, inherited_write);
                found = true;
            } else if r != 0 {
                source.forward(&mut self.edges, r, from, to);
            }
            source.remaining &= uncovered;
            cursor = source.previous;
        }
        if !found && uncovered != 0 {
            if r == 0 {
                self.wildcard = Some(self.sources.len());
            } else {
                self.latest.insert(r, self.sources.len());
            }
            self.sources.push(Source {
                state: from,
                remaining: Source::conflicts(from, inherited_write) & uncovered,
                previous,
            });
        }
    }
}
