//! A nonzero checked CBV word proves a lower bound on the size of
//! that descriptor and rules out a null address. Only propagate this
//! fact on the nonzero edge. The table entry is constant for this
//! dispatch. Buffer contents are still read at every original site.
use super::super::{
    bindings::{Binding, Plan, ResourceKind},
    cfg, guarded, invalid,
    ir::{Exit, Id, Inst, Op, Scalar, Shader, Ty, UINT},
    memory, wave, Optimization, Result,
};
use crate::DescriptorRangeType;
use std::collections::BTreeMap;

#[derive(Default, PartialEq)]
pub(in crate::native_dxil) struct CheckedCbv {
    // First word of each load whose entire live mask is covered.
    bases: BTreeMap<Id, u32>,
    spans: BTreeMap<Id, (Id, super::WordSpan)>,
    standalone: bool,
}

struct Row {
    handle: Id,
    first: u32,
    mask: u32,
}

fn row(ir: &Shader, plan: &Plan, i: &Inst) -> Option<Row> {
    if !matches!(i.op, Op::Dx { opcode: 59, .. }) {
        return None;
    }
    let id = i.result?;
    let &[handle, index] = i.args.as_slice() else {
        return None;
    };
    let r = &plan.access[*plan.handles.get(&handle)?];
    if !matches!(r.binding, Binding::Table { .. })
        || !matches!(r.kind, ResourceKind::ConstantBuffer { .. })
        || !guarded::singleton(r)
        || r.class != DescriptorRangeType::Cbv
        || !r.read
        || r.write
        || r.atomic
        || r.globally_coherent
        || r.raster_ordered
        || r.guarded_raw
        || r.guarded_texture
        || r.inactive.is_some()
        || r.indexed_draw.is_some()
        || memory::atomic::may_alias_for(&plan.access, r, plan.compat)
        || plan.ordered.typed(r)
        || plan.memory.omitted_value(id)
        || plan.prepared_reads.contains(&id)
        || plan.constant_cbv.contains(&id)
        || plan.entry_words.source(id).is_some()
        || !matches!(ir.values[id].ty, Ty::CBuffer(Scalar::U32 | Scalar::F32))
    {
        return None;
    }
    let mask = plan.entry_words.mask(id, *plan.load_lanes.get(&id)?);
    let first = ir.uint(index).ok()?.checked_mul(16)? / 4;
    (1..=15).contains(&mask).then_some(Row {
        handle,
        first,
        mask,
    })
}

// A direct integer comparison is essential. A bitcast, a floating
// comparison or a branch on an expression can also distinguish other
// values. Only the particular extracted lane proves a size bound.
fn proof(
    ir: &Shader,
    plan: &Plan,
    defs: &[Option<&Inst>],
    exit: &Exit,
) -> Option<(usize, Id, u32)> {
    let &Exit::Branch { cond, yes, no } = exit else {
        return None;
    };
    let cmp = defs[cond]?;
    let Op::Compare {
        predicate,
        flags: 0,
    } = cmp.op
    else {
        return None;
    };
    let target = match predicate {
        32 => no,  // eq
        33 => yes, // ne
        _ => return None,
    };
    let &[left, right] = cmp.args.as_slice() else {
        return None;
    };
    let word = if ir.uint(right).ok() == Some(0) {
        left
    } else if ir.uint(left).ok() == Some(0) {
        right
    } else {
        return None;
    };
    let extract = defs[word]?;
    let Op::Extract(lane @ 0..=3) = extract.op else {
        return None;
    };
    let load = *extract.args.first()?;
    let site = row(ir, plan, defs[load]?)?;
    if ir.values[word].ty != UINT
        || ir.values[load].ty != Ty::CBuffer(Scalar::U32)
        || site.mask & (1 << lane) == 0
    {
        return None;
    }
    Some((target, site.handle, site.first + lane + 1))
}

impl CheckedCbv {
    fn collect(ir: &Shader, plan: &Plan) -> Option<Self> {
        if ir.disable_optimizations
            || !wave::is_compute(ir)
            || !plan.inactive_tests.is_empty()
            || !ir
                .blocks
                .iter()
                .any(|b| matches!(b.exit, Exit::Branch { .. }))
        {
            return None;
        }
        let mut defs = vec![None; ir.values.len()];
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if let Some(id) = i.result {
                defs[id] = Some(i);
            }
        }
        let mut facts = BTreeMap::new();
        let pred = cfg::predecessors(&ir.blocks).ok()?;
        for (b, block) in ir.blocks.iter().enumerate() {
            if let Some((to, handle, words)) = proof(ir, plan, &defs, &block.exit) {
                // One incoming edge, not just one distinct predecessor.
                // Exclude the implicit entry edge and any bypass or backedge.
                if to != 0 && pred[to] == [b] {
                    facts.insert(to, (handle, words));
                }
            }
        }
        if facts.is_empty() {
            return None;
        }
        let order = cfg::order(&ir.blocks).ok()?;
        let parent = cfg::dominators(&order, &pred);
        let mut children = vec![vec![]; ir.blocks.len()];
        for &b in order.iter().skip(1) {
            children[parent[b]?].push(b);
        }

        // Enter and leave each dominator subtree iteratively. A proof
        // discovered on one arm must not leak into a sibling or join.
        let mut out = Self::default();
        let mut bounds = vec![0u32; ir.values.len()];
        let mut stack = vec![(0, None)];
        while let Some((b, undo)) = stack.pop() {
            if let Some((handle, old)) = undo {
                bounds[handle] = old;
                continue;
            }
            if let Some(&(handle, words)) = facts.get(&b) {
                stack.push((b, Some((handle, bounds[handle]))));
                bounds[handle] = bounds[handle].max(words);
            }
            for i in &ir.blocks[b].code {
                if let Some(site) = row(ir, plan, i) {
                    let end = site.first + (u32::BITS - site.mask.leading_zeros());
                    if end <= bounds[site.handle] {
                        out.bases.insert(i.result?, site.first);
                    }
                }
            }
            stack.extend(children[b].iter().map(|&c| (c, None)));
        }
        Some(out)
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let out = Self::collect(ir, plan).unwrap_or_default();
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if i.result.is_some_and(|id| out.bases.contains_key(&id)) {
                changes.push(Optimization::inst(
                    "checked_cbv",
                    i,
                    "reuse the byte bound proved by a dominating nonzero CBV word",
                ));
            }
        }
        out
    }

    fn spans(ir: &Shader, plan: &Plan, standalone: bool) -> BTreeMap<Id, (Id, super::WordSpan)> {
        // The original compute pass only shares an existing cold helper.
        // The independent pass can emit it even without a structured SRV.
        let mut out = BTreeMap::new();
        if ir.disable_optimizations
            || !plan.inactive_tests.is_empty()
            || (!standalone && (!wave::is_compute(ir) || !super::needs_partial_record(plan)))
        {
            return out;
        }
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            let (Some(id), Some(site)) = (i.result, row(ir, plan, i)) else {
                continue;
            };
            if plan.checked_cbv.base(id).is_some() || plan.constant_rows.base(id).is_some() {
                continue;
            }
            let span = if standalone {
                super::WordSpan::masked
            } else {
                super::WordSpan::new
            };
            if let Some(span) = span(site.first, site.mask, ir.values[id].ty) {
                out.insert(id, (site.handle, span));
            }
        }
        out
    }

    pub(in crate::native_dxil) fn mark_spans(
        ir: &Shader,
        plan: &mut Plan,
        changes: &mut Vec<Optimization>,
        standalone: bool,
    ) {
        let spans = Self::spans(ir, plan, standalone);
        if spans.is_empty() {
            return;
        }
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if i.result.is_some_and(|id| spans.contains_key(&id)) {
                changes.push(Optimization::inst(
                    if standalone {
                        "table_rows"
                    } else {
                        "cbv_spans"
                    },
                    i,
                    if standalone {
                        "check through the last live CBV word once and load only requested lanes"
                    } else {
                        "test the complete CBV prefix once and retain per-word checks on short rows"
                    },
                ));
            }
        }
        plan.checked_cbv.spans = spans;
        plan.checked_cbv.standalone = standalone;
    }

    pub(super) fn needs_helper(&self) -> bool {
        !self.spans.is_empty()
    }

    pub(super) fn span(&self, id: Id) -> Option<super::WordSpan> {
        self.spans.get(&id).map(|&(_, span)| span)
    }

    pub(super) fn verify(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        if !self.spans.is_empty() && Self::spans(ir, plan, self.standalone) != self.spans {
            return Err(invalid("verified CBV word span changed before emission"));
        }
        if !self.bases.is_empty() && !Self::collect(ir, plan).is_some_and(|p| p.bases == self.bases)
        {
            return Err(invalid("verified CBV byte bound changed before emission"));
        }
        Ok(())
    }

    pub(super) fn base(&self, id: Id) -> Option<u32> {
        self.bases.get(&id).copied()
    }
}
