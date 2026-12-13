//! Eliminate only integer clamps implied by an existing coordinate
//! conversion. The bound is the original scalar SSA value, not an image
//! type, axis number, matching dimension at capture time or common handle.
use super::{bits, CoordinateCast, Fact, Id, Inst, Op, Optimization, Plan, Shader, UINT};

mod offsets;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bound {
    Unknown,
    Dimension(Id),
    Scaled(Id),
    Shifted(Id),
    // Inclusive upper bound E or max(E - 1, 0). Both admit E == 0.
    Inclusive(Id),
    Interior(Id),
    Last(Id),
    // x - 1 wraps at zero. Only signed max with zero repairs it.
    Predecessor(Id),
    LastCandidate(Id),
    // x + 1 fits in a positive int but may be outside the view.
    Successor,
}

impl Bound {
    fn nonnegative(self) -> bool {
        use Bound::*;
        matches!(
            self,
            Dimension(_) | Inclusive(_) | Interior(_) | Last(_) | Successor
        )
    }

    fn bounded_by(self, upper: Bound) -> bool {
        use Bound::*;
        match (self, upper) {
            (Inclusive(x) | Interior(x) | Last(x), Dimension(y)) => x == y,
            (Interior(x), Last(y)) => x == y,
            _ => false,
        }
    }
}

// All proven extents are exact integers in [0, 32768]. A rounded product
// by a finite [0,1] factor cannot exceed E. E - 0.5 is representable
// throughout that interval, so the shifted product cannot round past it.
// The checked lower clamp and truncation then give at most max(E - 1, 0).
fn classify(
    ir: &Shader,
    plan: &Plan,
    facts: &[Fact],
    bounds: &[Bound],
    id: Id,
    i: &Inst,
) -> (Bound, Option<usize>) {
    use Bound::*;
    let a = &i.args;
    if matches!(facts[id], Fact::UnsignedExtent) {
        return (Dimension(id), None);
    }
    if let Op::Cast(5) = i.op {
        if let Dimension(e) = bounds[a[0]] {
            return (Scaled(e), None);
        }
    }
    if let Some(cast) = plan.coordinate_casts.get(&id) {
        return match (cast, bounds[a[0]]) {
            (CoordinateCast::Direct, Scaled(e)) => (Inclusive(e), None),
            (CoordinateCast::ClampLow, Shifted(e)) => (Interior(e), None),
            _ => (Unknown, None),
        };
    }
    let [first, second] = a.as_slice() else {
        return (Unknown, None);
    };
    for (index, x, y) in [(0, *first, *second), (1, *second, *first)] {
        let b = bounds[x];
        let literal = || bits(&ir.values, y);
        match i.op {
            Op::Binary { code: 2, .. } if matches!(facts[y], Fact::Unit) => {
                if let Scaled(e) = b {
                    return (Scaled(e), None);
                }
            }
            Op::Binary { code: 0, .. } if matches!(facts[id], Fact::Shifted) => {
                if let Scaled(e) = b {
                    return (Shifted(e), None);
                }
            }
            Op::Binary { code: 0, flags: 0 } if ir.values[id].ty == UINT => match (b, literal()) {
                (Dimension(e), Some(u32::MAX)) => return (LastCandidate(e), None),
                (Inclusive(e) | Interior(e), Some(u32::MAX)) => return (Predecessor(e), None),
                (Inclusive(_) | Interior(_), Some(1)) => return (Successor, None),
                _ => {}
            },
            Op::Dx { opcode: 37, .. } if literal() == Some(0) => match b {
                LastCandidate(e) => return (Last(e), None),
                Predecessor(e) => return (Interior(e), None),
                _ if b.nonnegative() => return (b, Some(index)),
                _ => {}
            },
            Op::Dx {
                opcode: 38 | 40, ..
            } if b.bounded_by(bounds[y]) => {
                return (b, Some(index));
            }
            _ => {}
        }
    }
    (Unknown, None)
}

pub(super) fn derive(
    ir: &Shader,
    plan: &mut Plan,
    facts: &[Fact],
    offset_loads: bool,
    changes: &mut Vec<Optimization>,
) {
    let mut bounds = vec![Bound::Unknown; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let Some(id) = i.result else { continue };
        let (bound, keep) = classify(ir, plan, facts, &bounds, id, i);
        bounds[id] = bound;
        if let Some(index) = keep {
            plan.coordinate_clamps.insert(id, index);
            changes.push(Optimization::inst(
                "coordinate_clamps",
                i,
                "integer clamp preserves a coordinate proven against this extent",
            ));
        }
    }
    if offset_loads {
        offsets::derive(ir, plan, &bounds, changes);
    }
}

#[cfg(test)]
mod tests {
    use super::Bound::*;

    #[test]
    fn relate_only_the_same_dimension_and_keep_the_upper_neighbor_guard() {
        for bound in [Inclusive(1), Interior(1), Last(1)] {
            assert!(bound.bounded_by(Dimension(1)));
            assert!(!bound.bounded_by(Dimension(2)));
            assert!(!bound.bounded_by(Last(2)));
        }
        assert!(Interior(1).bounded_by(Last(1)));
        assert!(!Inclusive(1).bounded_by(Last(1)));
        assert!(Successor.nonnegative());
        for bound in [
            Unknown,
            Successor,
            Predecessor(1),
            LastCandidate(1),
            Scaled(1),
            Shifted(1),
        ] {
            assert!(!bound.bounded_by(Dimension(1)));
            assert!(!bound.bounded_by(Last(1)));
        }
        assert!(!Predecessor(1).nonnegative());
        assert!(!LastCandidate(1).nonnegative());
    }
}
