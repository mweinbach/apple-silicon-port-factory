//! Drop the byte-offset clamp for immutable private tables on a proven
//! counted backedge. Never speculate a load or change a lane's schedule.
use super::*;
use crate::native_dxil::{cfg, wave, Optimization};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) omit: BTreeSet<Id>,
    loads: BTreeMap<Id, Lookup>,
}

impl Plan {
    pub(super) fn uses_base(&self, base: Id) -> bool {
        self.loads.values().any(|l| l.base == base)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lookup {
    address: Id,
    base: Id,
    index: Id,
}

fn number(ir: &Shader, id: Id) -> Option<u32> {
    (ir.ty(id).ok()? == UINT && !ir.refined.contains_key(&id)).then(|| ir.uint(id).ok())?
}

// The only entry starts at zero. Each returning edge carries precisely
// next = i + 1. The equality takes the exit, so along the other edge
// 1 <= next < limit. Neither the increment nor the proven byte offset
// can wrap. No assumption about lane uniformity is required.
fn induction(
    ir: &Shader,
    header: usize,
    entry: usize,
    latch: usize,
    cond: Id,
) -> Option<(Id, u32)> {
    let code = &ir.blocks[header].code;
    let def = |id| code.iter().find(|i| i.result == Some(id));
    let cmp = def(cond)?;
    if !matches!(
        cmp.op,
        Op::Compare {
            predicate: 32,
            flags: 0
        }
    ) || ir.ty(cond).ok()? != BOOL
    {
        return None;
    }
    let &[next, stop] = cmp.args.as_slice() else {
        return None;
    };
    let limit = number(ir, stop)?;
    if !(2..=u32::MAX / 4).contains(&limit) || ir.ty(next).ok()? != UINT {
        return None;
    }
    let increment = def(next)?;
    let &[index, one] = increment.args.as_slice() else {
        return None;
    };
    if !matches!(increment.op, Op::Binary { code: 0, .. })
        || number(ir, one)? != 1
        || ir.ty(index).ok()? != UINT
    {
        return None;
    }
    let phi = def(index)?;
    let Op::Phi(edges) = &phi.op else { return None };
    let seed = match (edges.as_slice(), phi.args.as_slice()) {
        ([a, b], [seed, update]) if *a == entry && *b == latch && *update == next => *seed,
        ([a, b], [update, seed]) if *a == latch && *b == entry && *update == next => *seed,
        _ => return None,
    };
    (number(ir, seed)? == 0).then_some((next, limit))
}

fn lookup(
    ir: &Shader,
    layout: &Layout,
    uses: &[usize],
    address: &Inst,
    load: &Inst,
    index: Id,
    limit: u32,
) -> Option<Lookup> {
    let Op::Memory(Access::Offset { bytes: 0, strides }) = &address.op else {
        return None;
    };
    let &[base, coordinate] = address.args.as_slice() else {
        return None;
    };
    let id = address.result?;
    let global = ir.globals.get(&base)?;
    if coordinate != index
        || strides != &[4]
        || uses.get(id) != Some(&1)
        || !matches!(ir.value(base).ok()?.data,Data::Address { base: allocation, bytes: 0 } if allocation == base)
        || !matches!(ir.ty(base).ok()?, Ty::Pointer { space: PRIVATE, .. })
        || !matches!(
            ir.ty(id).ok()?,
            Ty::Pointer {
                space: PRIVATE,
                scalar: Some(Scalar::F32)
            }
        )
        || layout.origins.get(&base) != Some(&base)
        || layout.origins.get(&id) != Some(&base)
        || layout.atomics.contains(&base)
        || layout.serialized.contains(&base)
        || layout.borrowed.contains_key(&base)
        || layout.locals.contains_key(&base)
        || global.words < limit
        || global.initial.as_ref()?.len() != global.words as usize
        || !matches!(load.op, Op::Memory(Access::Load))
        || load.args != [id]
        || ir.ty(load.result?).ok()? != FLOAT
    {
        return None;
    }
    Some(Lookup {
        address: id,
        base,
        index,
    })
}

fn candidate<'a>(
    ir: &'a Shader,
    layout: &Layout,
    uses: &[usize],
    pred: &[Vec<usize>],
    header: usize,
    body: &BTreeSet<usize>,
) -> Option<Vec<(&'a Inst, Lookup)>> {
    if body.len() != 2 || header == 0 {
        return None;
    }
    let block = &ir.blocks[header];
    let Exit::Branch {
        cond,
        yes: exit,
        no: latch,
    } = block.exit
    else {
        return None;
    };
    let &[a, b] = pred[header].as_slice() else {
        return None;
    };
    let entry = if a == latch {
        b
    } else if b == latch {
        a
    } else {
        return None;
    };
    if latch == header
        || latch == 0
        || !body.contains(&latch)
        || body.contains(&entry)
        || body.contains(&exit)
        || entry == exit
        || pred[latch] != [header]
        || !matches!(ir.blocks[entry].exit,Exit::Jump(to) if to==header)
        || !matches!(ir.blocks[latch].exit,Exit::Jump(to) if to==header)
        || block.code.iter().any(|i| {
            !matches!(
                i.op,
                Op::Phi(_)
                    | Op::Binary { .. }
                    | Op::Compare { .. }
                    | Op::Cast(_)
                    | Op::Select
                    | Op::Extract(_)
                    | Op::Dx { opcode: 62, .. }
            )
        })
    {
        return None;
    }
    let (index, limit) = induction(ir, header, entry, latch, cond)?;
    // Only consume complete address/load pairs. Reject the region as a
    // whole if a pointer escapes or any participating array is shorter.
    let mut pairs = ir.blocks[latch].code.chunks_exact(2);
    if pairs.len() == 0 || !pairs.remainder().is_empty() {
        return None;
    }
    pairs
        .by_ref()
        .map(|pair| {
            let item = lookup(ir, layout, uses, &pair[0], &pair[1], index, limit)?;
            Some((&pair[1], item))
        })
        .collect()
}

pub(super) fn derive(
    ir: &Shader,
    layout: &Layout,
    changes: &mut Vec<Optimization>,
) -> Option<Box<Plan>> {
    if ir.disable_optimizations
        || !wave::is_compute(ir)
        || layout.masked_sync.is_some()
        || layout.payload.is_some()
        || !layout.borrowed.is_empty()
        || !ir.refined.is_empty()
        || !ir.globals.values().any(|g| g.initial.is_some())
    {
        return None;
    }
    let order = cfg::order(&ir.blocks).ok()?;
    let pred = cfg::predecessors(&ir.blocks).ok()?;
    let loops = cfg::natural_loops(&ir.blocks, &order, &pred)?;
    if loops.is_empty() {
        return None;
    }
    let mut uses = vec![0usize; ir.values.len()];
    for block in &ir.blocks {
        for id in block
            .code
            .iter()
            .flat_map(|i| i.args.iter().copied())
            .chain(block.exit.operand())
        {
            *uses.get_mut(id)? += 1;
        }
    }
    let mut plan = Plan::default();
    for (header, body) in loops {
        if let Some(items) = candidate(ir, layout, &uses, &pred, header, &body) {
            for (load, item) in items {
                plan.omit.insert(item.address);
                plan.loads.insert(load.result?, item);
                changes.push(Optimization::inst(
                    "private_loop_bounds",
                    load,
                    "index an immutable private table on the bounded return edge",
                ));
            }
        }
    }
    (!plan.loads.is_empty()).then(|| Box::new(plan))
}

impl Plan {
    pub(super) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        i: &Inst,
        native_half: bool,
    ) -> Result<bool> {
        let Some(id) = i.result else { return Ok(false) };
        let Some(&Lookup {
            address,
            base,
            index,
        }) = self.loads.get(&id)
        else {
            return Ok(false);
        };
        if !matches!(i.op, Op::Memory(Access::Load)) || i.args != [address] {
            return Err(invalid("stale private table load"));
        }
        if native_half && ir.ty(id)? == MIN_FLOAT {
            writeln!(s, "  v{id} = half(as_type<float>(pf_mem{base}[v{index}]));").unwrap();
        } else {
            writeln!(s, "  v{id} = as_type<float>(pf_mem{base}[v{index}]);").unwrap();
        }
        Ok(true)
    }
}
