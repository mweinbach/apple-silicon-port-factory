//! A conditional resize must be valid alongside the already admitted
//! independently empty path. Keep Activity on that path. Never spend a
//! grant, remember a speculative access or publish a conditional write.
//! Restrict the rest of the Execute to decisions valid in both histories.
use super::super::{resize::Resize, Registry};
use super::{Bound, Conflict, Earlier, Operation, Pins, Publication, QueueId, Range};
use crate::metal::native::{empty::Arguments, tiles::pair::Watch};
use std::{collections::HashMap, sync::Arc};

struct Writer {
    step: usize,
    old: Range,
    earlier: Earlier,
    destination: Bound,
    list: u64,
    capacity: u32,
    watch: Arc<Watch>,
    operands: Vec<Range>,
}

struct Candidate {
    writer: Writer,
    reader: Arc<Watch>,
    capacity: u32,
    cut: usize,
    prior_inputs: Vec<Range>,
    declined: Option<&'static str>,
}

// At most one optional pair per Execute. Both steps and the possible
// reader must be in one recorded list. The suffix includes *all* lists.
#[derive(Default)]
pub(super) struct Pending {
    tracking: bool,
    inputs: HashMap<
        usize,
        Vec<Range>,
        std::hash::BuildHasherDefault<crate::metal::resource::U64MixHasher>,
    >,
    first: Option<Writer>,
    candidate: Option<Candidate>,
}

fn overlaps(a: Range, b: Range) -> bool {
    a.heap == b.heap && a.lo < b.hi && b.lo < a.hi
}

impl Pending {
    // Keep the original first growth candidate, even if a shrink was
    // seen first. Neither choice changes the walk or arms a GPU role.
    fn has_growth(&self) -> bool {
        self.candidate.as_ref().is_some_and(|c| {
            let w = &c.writer;
            w.destination.image.grows_from(w.earlier.image)
        })
    }

    pub(super) fn begin_list(&mut self, track: bool) {
        self.tracking = track;
        self.inputs.clear();
        self.first = None;
    }

    // A later full transfer can consume a same-owner writer tag even
    // without switching that input's allocation. A conditional read or
    // write could have consumed the tag. Exclude that dependency too.
    pub(super) fn check_links(&mut self, op: &Operation) {
        if let Some(c) = &mut self.candidate {
            if !op.pending.is_empty()
                && c.writer
                    .operands
                    .iter()
                    .any(|r| op.writers.contains_key(&r.owner))
            {
                c.declined = Some("later transfer could depend on a conditional input tag");
            }
        }
    }
}

impl Publication {
    pub(in crate::metal::native::registry) fn check_pair_mask(
        &mut self,
        ranges: &[(Range, usize)],
    ) {
        if let Some(c) = &mut self.pair.candidate {
            // Even a masked-out alias can consult the predecessor tail.
            if ranges.iter().any(|&(r, _)| {
                overlaps(r, c.writer.old) || c.writer.operands.iter().any(|&s| overlaps(r, s))
            }) {
                c.declined = Some("later indexed selection could depend on conditional storage");
            }
        }
    }
}

impl Operation {
    // Called only after the *entire* original empty admission succeeded,
    // including sole whole bindings, no projection, exact final table
    // sources, and an intact ungranted earlier indirect reader. The list
    // length is the submitted view's bound, never the underlying buffer.
    pub(super) fn consider_pair(
        &self,
        step: usize,
        c: &Conflict,
        b: Bound,
        args: &Arguments,
        watch: Arc<Watch>,
        keep: &mut Pins,
    ) {
        let pair = &mut keep.handoffs.pair;
        if !pair.tracking
            || pair.has_growth()
            || (pair.candidate.is_some() && !b.image.grows_from(c.earlier.image))
        {
            return;
        }
        let Some(proof) = &args.proof else { return };
        let Some((row, list)) = self.list else { return };
        let Ok(bytes) = u32::try_from(list.metadata) else {
            return;
        };
        let Some(operands) = keep.dispatch.as_ref().and_then(|s| s.plain_ranges()) else {
            return;
        };
        if !proof.uses_gather()
            || row != proof.list()
            || list.gpu_va == 0
            || list.gpu_va % 4 != 0
            || list.texture_view_id != 0
            || bytes == 0
            || bytes % 4 != 0
            || b.texture == 0
            // require_empty checked the direction, containment or free
            // extension. Both groups must still see the *whole* tag,
            // including any suffix outside the incoming allocation.
            || keep.activity.earlier(c.old) != Some((c.old.owner, c.earlier))
            || operands
                .iter()
                .any(|&r| r != c.next && !keep.activity.uncontested(r))
        {
            return;
        }
        let capacity = bytes / 4;
        if b.write {
            if proof.destinations() == [b.row] && self.first.get(&b.range.owner) == Some(&true) {
                pair.first = Some(Writer {
                    step,
                    old: c.old,
                    earlier: c.earlier,
                    destination: b,
                    list: list.gpu_va,
                    capacity,
                    watch,
                    operands,
                });
            }
            return;
        }
        let Some(mut writer) = pair.first.take() else {
            return;
        };
        if writer.step.checked_add(1) != Some(step)
            || writer.old != c.old
            || writer.earlier != c.earlier
            || writer.destination.range != b.range
            || writer.destination.image != b.image
            || !proof.bindings()[b.row].texel_load
        {
            return;
        }
        // The real argument read precedes each staged group. Check across
        // both groups as well as the ordinary simultaneous checks within
        // each. On the positive path the only alias change is the target.
        for r in operands {
            if writer.operands.iter().any(|&s| s != r && overlaps(s, r)) {
                writer
                    .watch
                    .decline("the two groups have other overlapping operands".into());
                return;
            }
            if !writer.operands.contains(&r) {
                writer.operands.push(r);
            }
        }
        let Some(prior_inputs) = pair.inputs.get(&c.earlier.step).cloned() else {
            return;
        };
        let Some(cut) = keep.depth.render_cut() else {
            return;
        };
        pair.candidate = Some(Candidate {
            writer,
            reader: watch,
            capacity,
            cut,
            prior_inputs,
            declined: None,
        });
    }
}

impl Pins {
    pub(super) fn save_pair_inputs(&mut self, step: usize) {
        let pair = &mut self.handoffs.pair;
        if pair.tracking && !pair.has_growth() {
            if let Some(inputs) = self.dispatch.as_ref().and_then(|s| s.plain_ranges()) {
                pair.inputs.insert(step, inputs);
            }
        }
    }

    // No speculative changes to any ordinary admission. Prove every
    // additional requirement while publication still holds all locks.
    // A decline leaves *both* independent GPU emptiness reports armed.
    pub(in crate::metal::native::registry) fn select_pair(
        &mut self,
        queue: Option<&QueueId>,
        live: Option<&Registry>,
        reserved: impl Fn(usize) -> bool,
        flights: impl FnOnce(Resize, &[Range]) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(c) = self.handoffs.pair.candidate.take() else {
            return Ok(());
        };
        let w = &c.writer;
        let b = w.destination;
        let prove = || -> Result<_, String> {
            if let Some(reason) = c.declined {
                return Err(reason.into());
            }
            let queue = queue
                .filter(|_| !self.invalidations.incomplete)
                .ok_or("requires complete observed queue")?;
            let live = live.ok_or("requires the live placement registry")?;
            let resize = self.prove_pair_resize(
                w.old,
                w.earlier.image,
                b.range,
                b.image,
                queue,
                live,
                reserved,
            )?;
            if !self.depth.pair_suffix(c.cut, resize, &w.operands) {
                return Err("later contact could depend on the ordered tile outcome".into());
            }
            let history =
                self.prove_pair_invalidation(w.old, w.earlier.image, b.range, b.image, queue)?;
            // Protect the full rounded target (including any extension),
            // predecessor and every placed operand of the three commands.
            let mut protected = w.operands.clone();
            protected.extend_from_slice(&c.prior_inputs);
            if !protected.contains(&b.range) || !protected.contains(&w.old) {
                return Err("missing ordered tile placement".into());
            }
            flights(resize, &protected)?;
            Ok((resize, history, protected))
        };
        let (resize, history, protected) = match prove() {
            Ok(p) => p,
            Err(reason) => {
                w.watch.decline(reason.clone());
                c.reader.decline(reason);
                return Ok(());
            }
        };
        let history = format!(
            "Heap {:#x}, old [{:#x},{:#x}) {:?}, incoming [{:#x},{:#x}) {:?}, DXGI {}. {history}",
            b.range.heap,
            w.old.lo,
            w.old.hi,
            w.earlier.image.size,
            b.range.lo,
            b.range.hi,
            b.image.size,
            b.image.format
        );
        w.watch.link(
            &c.reader,
            w.list,
            w.capacity,
            c.capacity,
            b.texture,
            b.image.size,
            history,
        )?;
        // The existing resize reservation includes both owners. The shared
        // flight requires joined physical and ordered feedback, quarantines
        // failures, and also checks aliases registered after publication.
        self.resizes.push(resize);
        self.handoffs.protected.extend(protected);
        Ok(())
    }
}
