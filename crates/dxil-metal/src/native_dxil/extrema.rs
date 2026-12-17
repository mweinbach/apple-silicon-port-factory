//! Numeric extrema with a closed set of consumers. Only a final addition
//! sees the payload, so retain the initial left operand for all-NaN paths.
use super::{bindings::Plan, cfg, ir::*, refactor, Optimization};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Debug)]
pub(super) struct Extrema {
    pub folds: BTreeSet<Id>,
    pub seeds: BTreeMap<Id, Id>,
    pub skip: BTreeMap<Id, Id>,
}

pub(super) fn derive(ir: &Shader, plan: &Plan, changes: &mut Vec<Optimization>) -> Option<Extrema> {
    if ir.disable_optimizations || !ir.can_quantize || ir.blocks.is_empty() {
        return None;
    }
    let mut defs = vec![None; ir.values.len()];
    let mut uses = vec![0usize; ir.values.len()];
    for (block, b) in ir.blocks.iter().enumerate() {
        for i in &b.code {
            if let Some(id) = i.result {
                defs[id] = Some((block, i));
            }
            for &id in &i.args {
                uses[id] += 1;
            }
        }
        if let Some(id) = b.exit.operand() {
            uses[id] += 1;
        }
    }
    let live = |id: Id| {
        ir.values[id].ty == FLOAT
            && !ir.refined.contains_key(&id)
            && !ir.undef(id)
            && !plan.memory.omitted_value(id)
            && plan.load_lanes.get(&id) != Some(&0)
            && !plan.fusions.contains_key(&id)
            && !plan.numeric_extrema.contains(&id)
    };
    let mut out = Extrema::default();
    let mut origins = BTreeMap::new();
    let mut carry = BTreeMap::new();
    let order = cfg::order(&ir.blocks).ok()?;
    let pred = cfg::predecessors(&ir.blocks).ok()?;
    let dom = cfg::dominators(&order, &pred);
    for &b in &order {
        for i in &ir.blocks[b].code {
            let (
                Op::Dx {
                    opcode: 35 | 36, ..
                },
                [a, x],
            ) = (&i.op, i.args[..].as_ref())
            else {
                continue;
            };
            let Some((owner, phi)) = defs[*a] else {
                continue;
            };
            let Op::Phi(edges) = &phi.op else { continue };
            let id = i.result?;
            if owner != b || edges.len() != 2 || !phi.args.contains(&id) {
                continue;
            }
            let back = usize::from(phi.args[1] == id);
            let seed = phi.args[1 - back];
            // A single-entry loop, with a materialized, strictly dominating seed.
            // No added variable may refer to a value local to another iteration.
            if ![id, *a, *x, seed].into_iter().all(live)
                || pred[b].len() != 2
                || !cfg::dominates(&dom, b, edges[back])
                || cfg::dominates(&dom, b, edges[1 - back])
                || !defs[seed].is_some_and(|(s, _)| s != b && cfg::dominates(&dom, s, b))
                || carry.insert(*a, id).is_some()
            {
                return None;
            }
            let root = origins.get(&seed).copied().unwrap_or(seed);
            origins.insert(id, root);
            out.folds.insert(id);
            // A masked update can ignore an input by re-inserting the seed.
            // The accumulator already includes it, even for a NaN seed.
            if let Some((here, sel)) = defs[*x] {
                if here == b && matches!(sel.op, Op::Select) && sel.args[1] == *a && uses[*x] == 1 {
                    if !live(sel.args[2]) || sel.args[2] == *a {
                        return None;
                    }
                    out.skip.insert(*x, seed);
                }
            }
        }
    }
    if origins.is_empty() {
        return None;
    }
    for b in &ir.blocks {
        if b.exit
            .operand()
            .is_some_and(|id| carry.contains_key(&id) || origins.contains_key(&id))
        {
            return None;
        }
        for i in &b.code {
            for (arg, &id) in i.args.iter().enumerate() {
                if let Some(&fold) = carry.get(&id) {
                    let user = i.result?;
                    if !(user == fold && arg == 0 || out.skip.contains_key(&user) && arg == 1) {
                        return None;
                    }
                }
                let Some(&root) = origins.get(&id) else {
                    continue;
                };
                let user = i.result?;
                match i.op {
                    Op::Phi(_) if carry.contains_key(&user) => {}
                    Op::Compare {
                        predicate: 1,
                        flags,
                    } if refactor::fast(flags) => {}
                    Op::Binary { code: 0, flags }
                        if arg == 0
                            && refactor::fast(flags)
                            && live(user)
                            && live(i.args[1])
                            && ir.uint(i.args[1]).ok() == Some(0x3f800000) =>
                    {
                        out.seeds.insert(user, root);
                    }
                    _ => return None,
                }
            }
        }
    }
    if out.seeds.is_empty() {
        return None;
    }
    for &id in &out.folds {
        changes.push(Optimization::inst(
            "numeric_extrema",
            defs[id]?.1,
            "use a numeric loop reduction and restore the initial NaN before adding one",
        ));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_dxil::{decode, stream};

    fn fixture() -> Shader {
        let c = crate::dxbc::Container::parse(include_bytes!("fixtures/extrema.dxil")).unwrap();
        let m = stream::module(
            crate::bitcode::dxil_part_bitcode(c.part(crate::dxbc::FOURCC_DXIL).unwrap()).unwrap(),
        )
        .unwrap();
        decode::import_inner(&m, &c, c.program().unwrap(), true).unwrap()
    }

    fn check(edit: impl FnOnce(&mut Shader, &mut Plan, &Extrema)) {
        let mut ir = fixture();
        let mut plan = Plan::new(&[], None, 0).unwrap();
        let original = derive(&ir, &plan, &mut vec![]).unwrap();
        assert_eq!(
            (
                original.folds.len(),
                original.seeds.len(),
                original.skip.len()
            ),
            (4, 4, 2)
        );
        // Both oppositely seeded second reductions need the original payload.
        assert_eq!(original.seeds.values().collect::<BTreeSet<_>>().len(), 1);
        assert!(original.skip.values().all(|id| original.folds.contains(id)));
        edit(&mut ir, &mut plan, &original);
        let mut report = vec![];
        assert!(derive(&ir, &plan, &mut report).is_none());
        assert!(report.is_empty());
    }

    #[test]
    fn reject_observers_of_zero_sign_or_nan_payload() {
        for op in [
            Op::Cast(11),
            Op::Compare {
                predicate: 1,
                flags: 0,
            },
            Op::Binary { code: 0, flags: 0 },
        ] {
            check(|ir, _, orig| {
                let dst = *orig.seeds.keys().next().unwrap();
                let i = ir
                    .blocks
                    .iter_mut()
                    .flat_map(|b| &mut b.code)
                    .find(|i| i.result == Some(dst))
                    .unwrap();
                i.op = op;
            });
        }
        check(|ir, _, orig| {
            let dst = *orig.seeds.keys().next().unwrap();
            let i = ir
                .blocks
                .iter_mut()
                .flat_map(|b| &mut b.code)
                .find(|i| i.result == Some(dst))
                .unwrap();
            i.args[1] = i.args[0];
        });
        check(|ir, _, orig| {
            let mask = *orig.skip.keys().next().unwrap();
            let sel = ir
                .blocks
                .iter_mut()
                .flat_map(|b| &mut b.code)
                .find(|i| i.result == Some(mask))
                .unwrap();
            sel.args.swap(1, 2);
        });
    }

    #[test]
    fn require_materialized_seeds_and_observers() {
        check(|ir, _, _| ir.disable_optimizations = true);
        check(|ir, _, _| ir.can_quantize = false);
        let initial = derive(&fixture(), &Plan::new(&[], None, 0).unwrap(), &mut vec![]).unwrap();
        for &id in initial
            .folds
            .iter()
            .chain(initial.skip.keys())
            .chain(initial.seeds.keys())
            .chain(initial.seeds.values().take(1))
        {
            check(|_, plan, _| {
                plan.load_lanes.insert(id, 0);
            });
        }
    }
}
