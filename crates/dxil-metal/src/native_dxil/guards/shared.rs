//! A single invocation can publish a flag and optional scalar fields to
//! its group. Suppress a field store only when the flag rules out *every*
//! reader after a shared-memory rendezvous. This neither moves the barrier
//! nor relaxes the separate convergence and control-flow checks.
use super::{super::memory::SHARED, edge::equality, *};

#[derive(Clone, Copy)]
pub(super) struct Guard {
    pub flag: Id,
    pub nonzero: bool,
}

// Return the compared word and the successors for zero and nonzero.
fn branch_on_zero(
    ir: &Shader,
    defs: &[Option<(usize, &Inst)>],
    b: usize,
) -> Option<(Id, usize, usize)> {
    let Exit::Branch { cond, yes, no } = ir.blocks[b].exit else {
        return None;
    };
    let (a, b, eq) = equality(defs[cond]?.1)?;
    let word = if ir.uint(a) == Ok(0) {
        b
    } else if ir.uint(b) == Ok(0) {
        a
    } else {
        return None;
    };
    (yes != no && ir.values[word].ty == UINT).then_some(if eq {
        (word, yes, no)
    } else {
        (word, no, yes)
    })
}

#[derive(Default)]
struct Word {
    store: Option<(usize, Id)>,
    loads: Vec<usize>,
}

fn direct_words(ir: &Shader) -> BTreeMap<Id, Word> {
    let mut words: BTreeMap<_, _> = ir
        .globals
        .iter()
        .filter(|(id, g)| {
            g.words == 1 && matches!(ir.values[**id].ty, Ty::Pointer { space: SHARED, .. })
        })
        .map(|(&id, _)| (id, Word::default()))
        .collect();
    // Exclude constant aliases as well as all pointer-producing uses,
    // atomics and additional writers. The normal layout checks still run.
    for (id, v) in ir.values.iter().enumerate() {
        if let Data::Address { base, .. } = v.data {
            if id != base {
                words.remove(&base);
            }
        }
    }
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            for &a in &i.args {
                let Some(w) = words.get_mut(&a) else { continue };
                match i.op {
                    Op::Memory(Access::Store) if i.args[0] == a && w.store.is_none() => {
                        w.store = Some((b, i.args[1]));
                    }
                    Op::Memory(Access::Load) => w.loads.push(b),
                    _ => {
                        words.remove(&a);
                    }
                }
            }
        }
    }
    words
}

pub(super) fn guards(
    ir: &Shader,
    defs: &[Option<(usize, &Inst)>],
    pred: &[Vec<usize>],
) -> Option<BTreeMap<Id, Guard>> {
    // Only plain compute entries. Linked stages can have extra consumers
    // of storage outside the instruction stream examined here.
    if ir.globals.is_empty()
        || ir.threads.contains(&0)
        || ir.mesh.is_some()
        || ir.graphics.is_some()
        || ir.geometry.is_some()
        || ir.tessellation.is_some()
    {
        return None;
    }
    // Exactly one local invocation takes the publishing arm. A component
    // test is unique only when the other two dimensions are singleton.
    let (lane, _, join) = branch_on_zero(ir, defs, 0)?;
    let id = defs[lane]?.1;
    match id.op {
        Op::Dx { opcode: 96, .. } => (),
        Op::Dx { opcode: 95, .. } => {
            let dim = ir.uint(id.args[0]).ok()? as usize;
            if dim >= 3 || (0..3).any(|n| n != dim && ir.threads[n] != 1) {
                return None;
            }
        }
        _ => return None,
    }
    let &[0, writer] = pred[join].as_slice() else {
        return None;
    };
    if !matches!(ir.blocks[writer].exit, Exit::Jump(b) if b == join) {
        return None;
    }
    // Every terminating invocation must rendezvous. After it no invocation
    // may publish again (which would also permit a second rendezvous).
    let mut seen = vec![false; ir.blocks.len()];
    let mut stack = vec![0];
    while let Some(b) = stack.pop() {
        if b == join || std::mem::replace(&mut seen[b], true) {
            continue;
        }
        if matches!(ir.blocks[b].exit, Exit::Return) {
            return None;
        }
        stack.extend(ir.blocks[b].exit.targets());
    }
    let (read, zero, nonzero) = branch_on_zero(ir, defs, join)?;
    let (b, load) = defs[read]?;
    if b != join || !matches!(load.op, Op::Memory(Access::Load)) {
        return None;
    }
    let sync = ir.blocks[join]
        .code
        .iter()
        .take_while(|i| i.result != Some(read))
        .any(|i| matches!(i.op, Op::Dx { opcode: 80, .. }) && ir.uint(i.args[0]) == Ok(9));
    if !sync {
        return None;
    }
    let words = direct_words(ir);
    let flag_word = words.get(&load.args[0])?;
    let (b, flag) = flag_word.store?;
    let (def, phi) = defs[flag]?;
    if b != writer
        || def != writer
        || flag_word.loads != [join]
        || !matches!(phi.op, Op::Phi(_))
        || !phi.args.iter().all(|&v| ir.uint(v).is_ok())
    {
        return None;
    }

    let mut result = BTreeMap::new();
    for (taken, other) in [(true, zero), (false, nonzero)] {
        // Include every block before the barrier and every block reachable
        // on the opposite flag value. No field read may occur in either set.
        let mut after = vec![false; ir.blocks.len()];
        stack.push(other);
        while let Some(b) = stack.pop() {
            if b == writer || b == join {
                return None;
            }
            if !std::mem::replace(&mut after[b], true) {
                stack.extend(ir.blocks[b].exit.targets());
            }
        }
        for (&addr, w) in &words {
            if w.store.is_some_and(|(b, _)| b == writer)
                && !w.loads.is_empty()
                && w.loads.iter().all(|&b| b != join && !seen[b] && !after[b])
            {
                result.insert(
                    addr,
                    Guard {
                        flag,
                        nonzero: taken,
                    },
                );
            }
        }
    }
    Some(result)
}
