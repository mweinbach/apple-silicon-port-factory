//! Refine only the checks of existing ordinary compute loads. Neither
//! grouping nor the original admissible set of intervening ops changes.
use super::*;
use crate::native_dxil::{wave, Passes};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Window {
    pub owner: Id,
    pub first: u32,
    pub mask: u32,
}

// Keep fields whole and in their original order. A gap is safe only
// because pf_partial_record tests each mask bit before a load. Start a
// new call on a repeat, reversal, or any field outside the four words.
fn extend(out: &mut Vec<Window>, leader: &mut usize, mut next: Window) -> bool {
    let merge = out.get_mut(*leader).filter(|w| {
        w.first + w.mask.ilog2() < next.first && next.first + next.mask.ilog2() < w.first + 4
    });
    let packed = if let Some(w) = merge {
        w.mask |= next.mask << (next.first - w.first);
        next.owner = w.owner;
        next.first = w.first;
        true
    } else {
        *leader = out.len();
        false
    };
    out.push(next);
    packed
}

// Rebuild at emission so the helper mask always describes the current
// live lanes. A newly invalid field cannot silently enlarge a window.
pub(super) fn windows(ir: &Shader, plan: &Plan, code: &[Inst]) -> Option<Vec<Window>> {
    let mut out = Vec::new();
    let mut leader = 0;
    let mut packed = false;
    for i in code.iter().filter(|i| !can_cross(ir, i)) {
        let owner = i.result?;
        field(ir, plan, i)?;
        packed |= extend(
            &mut out,
            &mut leader,
            Window {
                owner,
                first: ir.uint(i.args[2]).ok()? / 4,
                mask: *plan.load_lanes.get(&owner)?,
            },
        );
    }
    packed.then_some(out)
}

impl RecordReads {
    pub(in crate::native_dxil) fn refine_compute(
        ir: &Shader,
        plan: &mut Plan,
        passes: Passes,
        changes: &mut Vec<Optimization>,
    ) {
        if !wave::is_compute(ir) || ir.disable_optimizations || !plan.inactive_tests.is_empty() {
            return;
        }
        for b in &ir.blocks {
            for (n, i) in b.code.iter().enumerate() {
                let Some(id) = i.result else { continue };
                let Some(&words) = plan.structured_words.get(&id) else {
                    continue;
                };
                if !words.checked(ir, plan, i) {
                    continue;
                }
                let Some(&entry) = plan.record_reads.at.get(&id) else {
                    if passes.record_limits
                        && plan.structured_words.get_mut(&id).unwrap().mark_single()
                    {
                        changes.push(Optimization::inst(
                            "record_limits",
                            i,
                            "use the checked word index without multiplying or capping",
                        ));
                    }
                    continue;
                };
                let Some(mut group) = entry else { continue };
                let Some((element, _)) = field(ir, plan, i) else {
                    continue;
                };
                let code = &b.code[n..=group.last];
                if code.iter().filter(|i| !can_cross(ir, i)).any(|i| {
                    !i.result
                        .and_then(|v| plan.structured_words.get(&v))
                        .is_some_and(|w| w.checked(ir, plan, i))
                }) {
                    continue;
                }
                if passes.record_limits && element.stride > 4 && element.stride.is_power_of_two() {
                    group.index_limit = true;
                    changes.push(Optimization::inst(
                        "record_limits",
                        i,
                        "check the requested span in index units before forming the record pointer",
                    ));
                }
                if passes.record_tails && windows(ir, plan, code).is_some() {
                    group.pack_tails = true;
                    changes.push(Optimization::inst(
                        "record_tails",
                        i,
                        "combine ordered short-record fields without reading unused words",
                    ));
                }
                plan.record_reads.at.insert(id, Some(group));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_sparse_word_order_and_all_repeated_observations() {
        // Includes holes, overlap, reversed words and a fifth lane.
        for first in 0..=4 {
            for second in 0..=4 {
                for a in 1..=15 {
                    for b in 1..=15 {
                        let mut windows = Vec::new();
                        let mut leader = 0;
                        let fields = [(first, a), (second, b), (2, 1), (3, 1), (4, 1)];
                        let mut expected = Vec::new();
                        for (owner, (first, mask)) in fields.into_iter().enumerate() {
                            extend(&mut windows, &mut leader, Window { owner, first, mask });
                            for lane in 0..4 {
                                if (mask >> lane) & 1 != 0 {
                                    expected.push(first + lane);
                                }
                            }
                        }
                        let mut actual = Vec::new();
                        for (i, w) in windows.iter().enumerate() {
                            assert!(w.owner <= i && w.mask <= 15);
                            if w.owner == i {
                                for lane in 0..4 {
                                    if (w.mask >> lane) & 1 != 0 {
                                        actual.push(w.first + lane);
                                    }
                                }
                            }
                            let (off, mask) = fields[i];
                            let shift = off - w.first;
                            assert!(shift < 4);
                            let head = windows[w.owner];
                            assert_eq!(head.first, w.first);
                            assert_eq!((head.mask >> shift) & mask, mask);
                        }
                        assert_eq!(expected, actual);
                    }
                }
            }
        }
    }
}
