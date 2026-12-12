//! Validate a short run of unconditional, read-only page accesses at its
//! first use. Keep the per-slot rank, written null and sample at each site.
use super::{ranges, Aligned, Id, Inst, Op, Optimization, Passes, Plan, Shader, Site};
use crate::native_dxil::ResourceKind as Kind;
use crate::native_dxil::{
    ir::{FLOAT, UINT},
    Binding,
};
use crate::DescriptorRangeType as Class;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

const MAX_SLOTS: usize = 8;
const MAX_SPAN: usize = 96;

// Allowed values of the *aligned base*, before the low bits are ORed
// in. Descriptor ranges can start or end partway through the final
// group. Compare the admitted base interval, not just the page number.
fn bounds(start: u32, count: u32, reg: Aligned) -> Option<(u64, u64)> {
    let step = u64::from(reg.width);
    let lo = u64::from(start.saturating_sub(reg.suffix)).next_multiple_of(step);
    let end = u64::from(start) + u64::from(count);
    let hi = end.checked_sub(u64::from(reg.suffix) + 1)? / step * step;
    (count != 0 && end <= (1u64 << 32) && lo <= hi).then_some((lo, hi))
}

#[derive(PartialEq, Eq, Copy, Clone)]
struct Key {
    owner: Id,
    base: Id,
    remainder: u32,
    bounds: (u64, u64),
}

#[derive(Copy, Clone)]
struct Request<'a> {
    inst: &'a Inst,
    id: Id,
    row: usize,
    key: Key,
    suffix: u32,
}

struct Schedule<'a> {
    ir: &'a Shader,
    plan: &'a Plan,
    pages: &'a BTreeMap<Id, Site>,
    origin: u32,
}

impl Schedule<'_> {
    fn request<'i>(&self, inst: &'i Inst) -> Option<Request<'i>> {
        let id = inst.result?;
        let &Site { owner, reg } = self.pages.get(&id)?;
        let row = self.plan.handles[&inst.args[0]];
        let r = &self.plan.access[row];
        if r.class != Class::Srv || !r.read || r.mip_guard.is_some() {
            return None;
        }
        Some(Request {
            inst,
            id,
            row,
            suffix: reg.suffix,
            key: Key {
                owner,
                base: reg.base,
                remainder: self.origin & (reg.width - 1),
                bounds: bounds(r.register, r.count?, reg)?,
            },
        })
    }

    // No operation moves except a directory membership check. A later
    // fault can avoid earlier pure computations or checked SRV reads,
    // never another diagnostic, control transfer, write or derivative.
    fn cross(&self, i: &Inst) -> bool {
        match i.op {
            Op::Extract(_) => true,
            Op::Cast(5 | 11)
            | Op::Binary {
                code: 0..=2 | 10..=12,
                ..
            } => i
                .result
                .is_some_and(|v| matches!(self.ir.values[v].ty, UINT | FLOAT)),
            Op::Binary { code: 7..=9, .. } => self.ir.uint(i.args[1]).is_ok_and(|k| k < 32),
            Op::Dx {
                opcode: 57 | 216 | 217,
                ..
            } => true,
            Op::Dx { opcode: 139, .. } => {
                let Some(&index) = self.plan.handles.get(&i.args[0]) else {
                    return false;
                };
                let r = &self.plan.access[index];
                r.class == Class::Srv
                    && matches!(r.binding, Binding::Table { .. })
                    && matches!(r.kind, Kind::Raw | Kind::Structured { .. })
                    && r.index_value.is_none()
                    && !r.guarded_index()
                    && !r.globally_coherent
                    && !r.raster_ordered
                    && !r.counter
            }
            _ => false,
        }
    }
}

pub(super) enum Step {
    Check {
        base: Id,
        remainder: u32,
        order: Vec<u32>,
    },
    Member,
    Restore(Id),
}

#[derive(Default)]
pub(super) struct Groups {
    pub(super) steps: BTreeMap<Id, Step>,
    pub(super) early_rank: bool,
    pub(super) runs: BTreeMap<Id, ranges::Member>,
    saved: BTreeSet<Id>,
}

#[derive(Clone, PartialEq, Eq)]
struct Previous {
    owner: Id,
    rows: BTreeMap<usize, Id>,
}

impl Previous {
    // Every lane reaching a join must have executed the same check and
    // stored the very same slots. An unseen edge (including the first
    // visit to a loop header) contributes no proof.
    fn incoming(pred: &[usize], exit: &[Option<Self>]) -> Option<Self> {
        let (&first, rest) = pred.split_first()?;
        let old = exit[first].as_ref()?;
        rest.iter()
            .all(|&p| exit[p].as_ref() == Some(old))
            .then(|| old.clone())
    }
}

impl Groups {
    pub(super) fn derive(
        ir: &Shader,
        plan: &Plan,
        pages: &BTreeMap<Id, Site>,
        origin: u32,
        passes: Passes,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut groups = Self {
            early_rank: passes.early_page_rank,
            ..Self::default()
        };
        if pages.is_empty() {
            return groups;
        }
        let (Ok(order), Ok(pred)) = (
            super::cfg::order(&ir.blocks),
            super::cfg::predecessors(&ir.blocks),
        ) else {
            return groups;
        };
        let ranges = passes.prepared_ranges && passes.prepared_pages && passes.prepared_gradients;
        let scan = Schedule {
            ir,
            plan,
            pages,
            origin,
        };
        let mut exit: Vec<Option<Previous>> = vec![None; ir.blocks.len()];
        for block in order {
            let mut last = Previous::incoming(&pred[block], &exit);
            let code = &ir.blocks[block].code;
            let mut start = 0;
            while start < code.len() {
                let Some(first) = scan.request(&code[start]) else {
                    start += 1;
                    continue;
                };
                let mut batch = vec![first];
                let mut bits = 1u32 << first.suffix;
                let mut end = start;
                for (offset, i) in code[start + 1..].iter().take(MAX_SPAN).enumerate() {
                    let Some(next) = scan.request(i) else {
                        if !scan.cross(i) {
                            break;
                        }
                        continue;
                    };
                    let bit = 1u32 << next.suffix;
                    if first.key != next.key || bits & bit != 0 {
                        break;
                    }
                    bits |= bit;
                    batch.push(next);
                    end = start + 1 + offset;
                    if batch.len() == MAX_SLOTS {
                        break;
                    }
                }
                groups.record(batch, &mut last, ranges, changes);
                start = end + 1;
            }
            exit[block] = last;
        }
        groups
    }

    fn record(
        &mut self,
        mut batch: Vec<Request<'_>>,
        last: &mut Option<Previous>,
        ranges: bool,
        changes: &mut Vec<Optimization>,
    ) {
        let owner = batch[0].key.owner;
        if let Some(old) = last.as_ref().filter(|prev| prev.owner == owner) {
            // A later straight-line region may mix checked rows with new
            // requests. Remove only the former, preserving the fault order
            // of every remaining entry and its exact execution mask.
            batch.retain(|q| {
                let Some(&source) = old.rows.get(&q.row) else {
                    return true;
                };
                self.saved.insert(source);
                self.steps.insert(q.id, Step::Restore(source));
                changes.push(Optimization::inst(
                    "restore_checked_slot",
                    q.inst,
                    "reuse the checked immutable texture row from a dominating group",
                ));
                false
            });
        }
        if batch.len() < 2 {
            return;
        }
        let first = batch[0];
        if self.early_rank {
            changes.push(Optimization::inst(
                "early_page_rank",
                first.inst,
                "select a safe first record while testing page membership",
            ));
        }
        let order = batch.iter().map(|v| v.suffix).collect::<Vec<_>>();
        if ranges {
            if let Some(low) = ranges::consecutive(&order) {
                for q in &batch {
                    self.runs.insert(
                        q.id,
                        ranges::Member {
                            leader: first.id,
                            low,
                            row: q.row,
                        },
                    );
                }
            }
        }
        self.steps.insert(
            first.id,
            Step::Check {
                base: first.key.base,
                remainder: first.key.remainder,
                order,
            },
        );
        for q in &batch[1..] {
            self.steps.insert(q.id, Step::Member);
            changes.push(Optimization::inst(
                "group_page_slots",
                q.inst,
                "check the aligned page mask once, preserving the first missing register",
            ));
        }
        *last = Some(Previous {
            owner: first.key.owner,
            rows: batch.iter().map(|v| (v.row, v.id)).collect(),
        });
    }

    pub(super) fn declare(&self, s: &mut String) {
        for &id in &self.saved {
            writeln!(s, "  constant ulong* pf_checked{id};").unwrap();
        }
    }

    pub(super) fn save(&self, s: &mut String, id: Id) {
        if self.saved.contains(&id) {
            writeln!(s, "    pf_checked{id} = pf_texture_slot;").unwrap();
        }
    }
}

// fits is common to this group, including the partially populated final
// page. An out-of-range request wins over the dense-page fallback. Pick
// the first missing suffix in instruction order, not numeric order.
// Shift the page down to its first admitted suffix, then back into
// source-register coordinates. Both shifts are in [0, 31].
pub(super) fn mask(
    s: &mut String,
    page: Id,
    base: Id,
    remainder: u32,
    order: &[u32],
    normalized: bool,
    live: bool,
) {
    let mask = order.iter().fold(0u32, |mask, k| mask | (1u32 << k));
    // A live run rejects a missing or unexpectedly null member
    // before any sample. The ordinary path admits written nulls.
    let op = if live { "& ~" } else { "| " };
    let bits = format!("pf_page{page}.mask {op}pf_page{page}.nulls");
    if normalized {
        writeln!(s, "    uint available = {bits};").unwrap();
    } else {
        writeln!(s, "    uint available = (({bits}) >> (((v{base} | {remainder}u) - pf_texture_base) & 31u)) << {remainder}u;").unwrap();
    }
    writeln!(
        s,
        "    uint missing = {mask}u & ~select(0u, available, fits);"
    )
    .unwrap();
}

// Inside the failure branch, missing is nonzero and contains bits
// only from order. For the longest monotonic tail its first missing
// member is the low or high set bit. Any earlier missing request must
// override that tentative result, in reverse instruction order.
fn ordered_tail(order: &[u32]) -> (&[u32], bool) {
    debug_assert!(order.len() >= 2);
    let mut first = order.len() - 2;
    let ascending = order[first] < order[first + 1];
    while first > 0 && (order[first - 1] < order[first]) == ascending {
        first -= 1;
    }
    (&order[..first], ascending)
}

pub(super) fn reject(
    s: &mut String,
    base: Id,
    order: &[u32],
    run: Option<ranges::Member>,
    priority: bool,
    reject: &str,
) {
    s.push_str("    if (missing != 0u) {\n");
    if !run.is_some_and(|r| ranges::fault_suffix(s, order, r.low)) {
        let (prefix, seed) = if priority && run.is_none() {
            let (prefix, ascending) = ordered_tail(order);
            (
                prefix,
                if ascending {
                    "ctz(missing)"
                } else {
                    "31u - clz(missing)"
                },
            )
        } else {
            (order, "0u")
        };
        writeln!(s, "      uint suffix = {seed};").unwrap();
        for &k in prefix.iter().rev() {
            writeln!(
                s,
                "      suffix = select(suffix, {k}u, (missing & {}u) != 0u);",
                1u32 << k
            )
            .unwrap();
        }
    }
    writeln!(
        s,
        "      pf_indexed_fault(pf_textures, v{base} | suffix);
{reject}    }}"
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_fault_uses_request_order_even_when_the_tail_has_gaps() {
        fn check(order: &mut [u32], start: usize) {
            if start < order.len() {
                for j in start..order.len() {
                    order.swap(start, j);
                    check(order, start + 1);
                    order.swap(start, j);
                }
                return;
            }
            let (prefix, ascending) = ordered_tail(order);
            for subset in 1..1u32 << order.len() {
                let mut mask = 0u32;
                for (i, &k) in order.iter().enumerate() {
                    mask |= ((subset >> i) & 1) << k;
                }
                let mut suffix = if ascending {
                    mask.trailing_zeros()
                } else {
                    31 - mask.leading_zeros()
                };
                for &k in prefix.iter().rev() {
                    if mask & (1u32 << k) != 0 {
                        suffix = k;
                    }
                }
                assert_eq!(suffix, order[subset.trailing_zeros() as usize]);
            }
        }
        // Every permutation and nonempty missing subset, including
        // the sign bit, the all-missing failure and out-of-order gaps.
        for n in 2..=MAX_SLOTS {
            let mut request = [31, 0, 17, 3, 4, 29, 15, 8];
            check(&mut request[..n], 0);
        }
        assert_eq!(ordered_tail(&[3, 0, 4]), (&[3][..], true));
        assert_eq!(ordered_tail(&[1, 4, 3, 0]), (&[1][..], false));
    }

    #[test]
    fn restore_at_join_requires_the_same_check_on_every_edge() {
        let previous = |owner, id| {
            Some(Previous {
                owner,
                rows: BTreeMap::from([(3, 7), (1, id)]),
            })
        };
        let exit = [
            previous(1, 8),
            previous(1, 8),
            previous(2, 8),
            previous(1, 9),
            None,
        ];
        assert!(Previous::incoming(&[0], &exit) == exit[0]);
        assert!(Previous::incoming(&[1, 0], &exit) == exit[0]);
        for pred in [&[][..], &[0, 2], &[0, 3], &[0, 1, 4], &[4, 0]] {
            assert!(Previous::incoming(pred, &exit).is_none());
        }
    }

    #[test]
    fn rebased_mask_matches_individual_membership() {
        for width in [2u32, 4, 8, 16, 32] {
            for origin in 0..32u32 {
                let remainder = origin & (width - 1);
                for block in [0, 32, 64, u32::MAX - 31] {
                    for inner in (0..32).step_by(width as usize) {
                        let base = block + inner;
                        let first = (base | remainder).wrapping_sub(origin);
                        for suffix in remainder..width {
                            let rel = (base | suffix).wrapping_sub(origin);
                            assert_eq!(rel >> 5, first >> 5);
                            assert_eq!(rel & !(width - 1), first);
                            let offset = first & 31;
                            let before = (1u32 << offset) - 1;
                            for mask in [0u32, !0, 0xff00_1234, 0x8123_4567, 0xaaaa_5555] {
                                let local = (mask >> offset) << remainder;
                                let rank = (local & ((1u32 << suffix) - 1)).count_ones();
                                let prefix = (mask & before).count_ones();
                                let original = (mask & ((1u32 << (rel & 31)) - 1)).count_ones();
                                assert_eq!(prefix + rank, original);
                                if mask == !0 {
                                    assert_eq!(first + rank, rel);
                                }
                            }
                            for bit in 0..32 {
                                let page = 1u32 << bit;
                                let available = (page >> (first & 31)) << remainder;
                                assert_eq!((available >> suffix) & 1, (page >> (rel & 31)) & 1);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn admission_equivalence_includes_the_last_partial_page() {
        let aligned = |suffix, width| Aligned {
            base: 1,
            suffix,
            width,
        };
        assert_eq!(bounds(0, 65, aligned(0, 16)), Some((0, 64)));
        assert_eq!(bounds(0, 65, aligned(3, 16)), Some((0, 48)));
        assert_eq!(bounds(3, 62, aligned(3, 16)), Some((0, 48)));
        assert_eq!(bounds(3, 62, aligned(1, 16)), Some((16, 48)));
        assert_eq!(bounds(2, 0, aligned(2, 16)), None);
        assert_eq!(bounds(0, 1, aligned(3, 16)), None);
        assert_eq!(
            bounds(u32::MAX, 1, aligned(31, 32)),
            Some((4294967264, 4294967264))
        );
        assert_eq!(bounds(u32::MAX, 2, aligned(0, 32)), None);
        for width in [2, 4, 8, 16, 32] {
            for suffix in 0..width {
                let reg = aligned(suffix, width);
                for start in [0, 1, 7, 13, 15, 16, 31, 32, 47, u32::MAX - 65] {
                    for count in [1, 2, 15, 16, 31, 32, 33, 64, 65] {
                        let interval = bounds(start, count, reg);
                        for base in [
                            0,
                            16,
                            32,
                            48,
                            64,
                            80,
                            112,
                            u32::MAX - 64,
                            u32::MAX - 32,
                            u32::MAX,
                        ] {
                            let base = base & !(width - 1);
                            let fits = (base | suffix).wrapping_sub(start) < count;
                            let admitted = interval
                                .is_some_and(|(lo, hi)| (lo..=hi).contains(&u64::from(base)));
                            assert_eq!(fits, admitted, "{width} {suffix} {start} {count} {base}");
                        }
                    }
                }
            }
        }
    }
}
