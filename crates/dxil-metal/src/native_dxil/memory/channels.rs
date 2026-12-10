//! Eliminate a private spill when a shader writes all four channels of a
//! single SampleLevel, then immediately indexes them. The index proof is
//! independent of resource selection. Nulls still produce the same vector.
use super::{Access, Layout};
use crate::native_dxil::{ir::*, Optimization};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Plan {
    pub(super) omit: BTreeSet<Id>,
    pub(super) loads: BTreeMap<Id, (Id, Id)>,
}

// Keep all accesses, including potential aliases, in execution order within
// one block. Ignore an unused lifetime pointer but never a fifth store.
fn match_array(
    ir: &Shader,
    defs: &[Option<&Inst>],
    base: Id,
    accesses: &[(usize, &Inst)],
) -> Option<(Id, Id)> {
    let (&(block, load), stores) = accesses.split_last()?;
    if stores.len() != 4
        || !matches!(load.op, Op::Memory(Access::Load))
        || ir.values[load.result?].ty != FLOAT
    {
        return None;
    }
    let mut source = None;
    for (lane, &(b, store)) in stores.iter().enumerate() {
        if b != block || !matches!(store.op, Op::Memory(Access::Store)) {
            return None;
        }
        let off = defs[store.args[0]]?;
        if !matches!(&off.op, Op::Memory(Access::Offset {bytes, strides}) if *bytes==lane as u32 * 4 && strides.is_empty())
            || off.args != [base]
        {
            return None;
        }
        let extract = defs[store.args[1]]?;
        if !matches!(extract.op, Op::Extract(n) if n==lane as u32) {
            return None;
        }
        let src = extract.args[0];
        if source.replace(src).is_some_and(|other| other != src) {
            return None;
        }
    }
    let src = source?;
    if ir.values[src].ty != Ty::Resource(Scalar::F32)
        || !matches!(defs[src]?.op, Op::Dx { opcode: 62, .. })
    {
        return None;
    }
    let ptr = defs[load.args[0]]?;
    if !matches!(&ptr.op,Op::Memory(Access::Offset{bytes:0,strides}) if strides==&[4])
        || ptr.args[0] != base
    {
        return None;
    }
    let index = ptr.args[1];
    let mask = defs[index]?;
    if !matches!(mask.op, Op::Binary { code: 10, .. }) || ir.uint(mask.args[1]).ok() != Some(3) {
        return None;
    }
    Some((src, index))
}

pub(super) fn derive(
    ir: &Shader,
    layout: &Layout,
    changes: &mut Vec<Optimization>,
) -> Option<Box<Plan>> {
    if ir.disable_optimizations {
        return None;
    }
    let mut possible: BTreeMap<_, Vec<_>> = layout
        .locals
        .iter()
        .filter_map(|(&base, &words)| {
            (words == 4 && !layout.atomics.contains(&base)).then_some((base, Vec::new()))
        })
        .collect();
    if possible.is_empty() {
        return None;
    }
    let mut defs = vec![None; ir.values.len()];
    let mut uses = vec![0usize; ir.values.len()];
    for (b, block) in ir.blocks.iter().enumerate() {
        if let Some(id) = block.exit.operand() {
            uses[id] += 1;
        }
        for inst in &block.code {
            if let Some(result) = inst.result {
                defs[result] = Some(inst);
            }
            for (n, &arg) in inst.args.iter().enumerate() {
                uses[arg] += 1;
                let Some(&base) = layout.origins.get(&arg) else {
                    continue;
                };
                let Some(accesses) = possible.get_mut(&base) else {
                    continue;
                };
                match inst.op {
                    Op::Memory(Access::Offset { .. } | Access::Bitcast)
                        if n == 0 && arg == base => {}
                    Op::Memory(Access::Lifetime) => {}
                    Op::Memory(Access::Load | Access::Store) if n == 0 && accesses.len() < 5 => {
                        accesses.push((b, inst))
                    }
                    _ => {
                        possible.remove(&base);
                    }
                }
            }
        }
    }
    let mut plan = Plan::default();
    for (base, accesses) in possible {
        let Some(pair) = match_array(ir, &defs, base, &accesses) else {
            continue;
        };
        let load = accesses[4].1;
        plan.loads.insert(load.result?, pair);
        plan.omit.insert(base);
        for &(_, store) in &accesses[..4] {
            let extract = store.args[1];
            if uses[extract] == 1 {
                plan.omit.insert(extract);
            }
        }
        changes.push(Optimization::inst(
            "channel_vectors",
            load,
            "read the bounded component of a sampled vector without a private array",
        ));
    }
    if plan.loads.is_empty() {
        return None;
    }
    for (&alias, &base) in &layout.origins {
        if plan.omit.contains(&base) {
            plan.omit.insert(alias);
        }
    }
    Some(Box::new(plan))
}
