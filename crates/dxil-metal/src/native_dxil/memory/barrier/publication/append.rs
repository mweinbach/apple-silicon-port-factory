//! Check the address calculation for a conditional append. This is only
//! about choosing an initial representation. Reduction order, bounds
//! guards, atomics and the actual data path stay in the emitted program.
use super::*;

type Cell = (Id, u32);

/// No store or exchange initializes the counter. One add per contributing
/// lane reserves a record. Choose a concrete start before any source access,
/// keeping the real RMW and its nondeterministic order. The only counter
/// read is after a rendezvous on the immediate successor. No lane can return
/// to the reservation. The caller must still prove group participation.
pub(super) fn publication(
    ir: &Shader,
    plan: &Plan,
    dom: &[Option<usize>],
    loops: &cfg::Loops,
    word: &Word,
) -> Option<(Id, BTreeSet<Cell>)> {
    let [(value, Some((reader, fence)))] = word.reads[..] else {
        return None;
    };
    let &(writer, n) = word.writes.first()?;
    let block = &ir.blocks[writer];
    let reserve = &block.code[n];
    if word.writes.len() != 1
        || !matches!(&reserve.op, Op::Memory(Access::Atomic(a)) if a.op == atomic::Operation::Add)
        || ir.uint(reserve.args[1]) != Ok(1)
        || !matches!(block.exit, Exit::Jump(b) if b == reader)
        || loops.values().any(|m| m.contains(&writer))
    {
        return None;
    }

    // A reduction can read record zero even when empty, then select away
    // the result. Give backing bits only to the first record's fixed loads
    // after publication. Any reservation of ticket zero overwrites them.
    let first = first_record(ir, writer, n)?;
    let arrays: BTreeSet<_> = first.keys().map(|&(base, _)| base).collect();
    let stores: BTreeSet<_> = first.values().copied().collect();
    let mut reads = BTreeSet::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        for (k, i) in block.code.iter().enumerate() {
            let Op::Memory(Access::Load | Access::Store | Access::Atomic(_)) = i.op else {
                continue;
            };
            let ptr = i.args[0];
            if !arrays.contains(&plan.memory.origins[&ptr]) || stores.contains(&ptr) {
                continue;
            }
            // Only the checked reservation may touch the array before
            // publication. This includes accesses through any alias.
            if !cfg::dominates(dom, reader, b) || (b == reader && k <= fence) {
                return None;
            }
            if let (Op::Memory(Access::Load), Data::Address { base, bytes }) =
                (&i.op, &ir.values[ptr].data)
            {
                let cell = (*base, bytes / 4);
                if first.contains_key(&cell) {
                    reads.insert(cell);
                }
            }
        }
    }
    Some((value, reads))
}

#[derive(Clone, Copy)]
struct Index {
    offset: u32,
    stride: u32,
}

impl Index {
    fn scale(self, k: u32) -> Option<Self> {
        Some(Self {
            offset: self.offset.checked_mul(k)?,
            stride: self.stride.checked_mul(k)?,
        })
    }

    fn add(self, k: u32) -> Option<Self> {
        Some(Self {
            offset: self.offset.checked_add(k)?,
            ..self
        })
    }
}

/// Follow every use of the returned ticket. Require constant-stride,
/// nonoverlapping shared records written in this block. Check the last
/// possible lane fits, without relying on an application dispatch limit.
fn first_record(ir: &Shader, writer: usize, n: usize) -> Option<BTreeMap<Cell, Id>> {
    let code = &ir.blocks[writer].code;
    let ticket = code[n].result?;
    let lanes = ir.threads.iter().try_fold(1u32, |p, &n| p.checked_mul(n))?;
    let mut indices = BTreeMap::from([(
        ticket,
        Index {
            offset: 0,
            stride: 1,
        },
    )]);
    let mut addresses = BTreeMap::new();
    let mut strides = BTreeMap::new();
    let mut first = BTreeMap::new();
    for i in &code[n + 1..] {
        if !i
            .args
            .iter()
            .any(|id| indices.contains_key(id) || addresses.contains_key(id))
        {
            continue;
        }
        match &i.op {
            Op::Binary { code, .. } if ir.values[i.result?].ty == UINT => {
                let (x, k) = if let Some(&x) = indices.get(&i.args[0]) {
                    (x, ir.uint(i.args[1]).ok()?)
                } else if matches!(code, 0 | 2) {
                    (*indices.get(&i.args[1])?, ir.uint(i.args[0]).ok()?)
                } else {
                    return None;
                };
                let index = match code {
                    0 => x.add(k)?,
                    2 => x.scale(k)?,
                    7 => x.scale(1u32.checked_shl(k)?)?,
                    _ => return None,
                };
                indices.insert(i.result?, index);
            }
            Op::Memory(Access::Offset { bytes, strides }) => {
                let [scale] = strides[..] else { return None };
                let base = i.args[0];
                let g = ir.globals.get(&base)?;
                let index = indices.get(&i.args[1])?.scale(scale)?.add(*bytes)?;
                let last = index
                    .stride
                    .checked_mul(lanes.checked_sub(1)?)?
                    .checked_add(index.offset)?;
                if g.initial.is_some()
                    || index.offset >= index.stride
                    || index.offset % 4 != 0
                    || index.stride % 4 != 0
                    || last / 4 >= g.words
                {
                    return None;
                }
                addresses.insert(i.result?, (base, index));
            }
            Op::Memory(Access::Store) => {
                let &(base, index) = addresses.get(&i.args[0])?;
                if indices.contains_key(&i.args[1])
                    || *strides.entry(base).or_insert(index.stride) != index.stride
                    || first.insert((base, index.offset / 4), i.args[0]).is_some()
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let derived = |id: &Id| indices.contains_key(id) || addresses.contains_key(id);
    for (b, block) in ir.blocks.iter().enumerate() {
        if block.exit.operand().as_ref().is_some_and(derived)
            || b != writer && block.code.iter().any(|i| i.args.iter().any(derived))
        {
            return None;
        }
    }
    (!first.is_empty()).then_some(first)
}
