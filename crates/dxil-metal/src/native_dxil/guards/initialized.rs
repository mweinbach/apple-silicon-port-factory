//! Private accesses in the Metal emitter check each word against the
//! allocation extent. A changed address or branch must also be unable to
//! read unwritten storage. Prove full initialization independently of the
//! chosen bits. Never fill gaps or infer a write from a dynamic index.
use super::*;

/// Record only statically addressed words reached through the checked
/// pointer graph. Other aliases still read and write the same allocation.
fn offsets(ir: &Shader) -> Result<Vec<Option<u32>>> {
    let mut known = vec![None; ir.values.len()];
    for b in cfg::order(&ir.blocks)? {
        for i in &ir.blocks[b].code {
            let Some(id) = i.result else { continue };
            known[id] = match &i.op {
                Op::Memory(Access::Alloca { .. }) => Some(0u32),
                Op::Memory(Access::Bitcast) => known[i.args[0]],
                Op::Memory(Access::Offset { bytes, strides }) => known[i.args[0]].and_then(|x| {
                    strides
                        .iter()
                        .zip(&i.args[1..])
                        .try_fold(x.checked_add(*bytes)?, |off, (&stride, &v)| {
                            off.checked_add(stride.checked_mul(ir.uint(v).ok()?)?)
                        })
                }),
                _ => None,
            };
        }
    }
    Ok(known)
}

pub(super) fn check(ir: &Shader, plan: &Plan, bases: BTreeSet<Id>) -> Result<()> {
    if bases.is_empty() {
        return Ok(());
    }
    let layout = &plan.memory;
    let fixed = offsets(ir)?;
    let mut budget = 16_000_000usize;
    for base in bases {
        if ir.globals.get(&base).is_some_and(|g| g.initial.is_some()) {
            continue;
        }
        if fixed[base] != Some(0) {
            return Err(unsupported("undef phi may affect non-private storage"));
        }
        let words = layout.words(ir, base)?;
        // Only two states cross a CFG edge. Keep partial write sets within
        // one block. Explore both states at joins, including loop headers.
        let mut seen = vec![[false; 2]; ir.blocks.len()];
        let mut work = vec![(0, false)];
        while let Some((b, mut full)) = work.pop() {
            if std::mem::replace(&mut seen[b][usize::from(full)], true) {
                continue;
            }
            let block = &ir.blocks[b];
            let targets = block.exit.targets();
            budget = budget
                .checked_sub(block.code.len() + targets.len() + 1)
                .ok_or_else(|| unsupported("undef phi storage proof budget"))?;
            let mut written = BTreeSet::new();
            for i in &block.code {
                match &i.op {
                    Op::Memory(Access::Lifetime) if layout.origins[&i.args[1]] == base => {
                        // Treat either lifetime boundary as losing all words.
                        full = false;
                        written.clear();
                    }
                    Op::Memory(Access::Store) if !full && layout.origins[&i.args[0]] == base => {
                        if let Some(off) = fixed[i.args[0]].filter(|&n| n / 4 < words) {
                            written.insert(off / 4);
                            full = written.len() == words as usize;
                        }
                    }
                    Op::Memory(Access::Load) if !full && layout.origins[&i.args[0]] == base => {
                        return Err(unsupported(
                            "undef phi may expose uninitialized private storage",
                        )
                        .at(i.loc));
                    }
                    _ => (),
                }
            }
            work.extend(targets.into_iter().map(|n| (n, full)));
        }
    }
    Ok(())
}
