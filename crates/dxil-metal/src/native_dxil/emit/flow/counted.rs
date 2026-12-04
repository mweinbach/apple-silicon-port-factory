//! A lane can return early from a counted loop without changing the iteration
//! on which the surviving lanes reach a wave. Prove this only for a single
//! chain from the header to the latch. Each side exit must end the invocation
//! without operations. The latch takes its decision from values equal across
//! the survivors on each visit. The decision can change between visits.
use super::{cfg, Exit, Op, Shader};
use crate::native_dxil::{
    ir::{Data, Id},
    wave,
};

pub(super) fn same_iteration(ir: &Shader, header: usize, inside: impl Fn(usize) -> bool) -> bool {
    if header == 0 || !wave::is_compute(ir) {
        return false;
    }
    let Ok(pred) = cfg::predecessors(&ir.blocks) else {
        return false;
    };
    let [a, b] = pred[header][..] else {
        return false;
    };
    let latch = match (inside(a), inside(b)) {
        (true, false) => a,
        (false, true) => b,
        _ => return false,
    };
    let Exit::Branch { cond, yes, no } = ir.blocks[latch].exit else {
        return false;
    };
    if !((yes == header && !inside(no)) || (no == header && !inside(yes))) {
        return false;
    }

    // Walk backwards to establish one entry and one back edge. Use the
    // actual edges, since a lexical selector can include a return trampoline.
    let mut next = latch;
    for _ in 0..ir.blocks.len() {
        if next == header {
            return uniform_counter(ir, header, cond);
        }
        let [p] = pred[next][..] else {
            return false;
        };
        if !inside(p)
            || ir.blocks[p]
                .exit
                .targets()
                .into_iter()
                .any(|t| t != next && !empty_return(ir, t))
        {
            return false;
        }
        next = p;
    }
    false
}

fn empty_return(ir: &Shader, mut b: usize) -> bool {
    for _ in 0..ir.blocks.len() {
        if !ir.blocks[b].code.is_empty() {
            return false;
        }
        match ir.blocks[b].exit {
            Exit::Return => return true,
            Exit::Jump(to) => b = to,
            _ => return false,
        }
    }
    false
}

fn uniform_counter(ir: &Shader, header: usize, cond: Id) -> bool {
    let mut defs = vec![None; ir.values.len()];
    // Source locations survive pruning. Use current CFG indices for phis.
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            if let Some(id) = i.result {
                defs[id] = Some((b, i));
            }
        }
    }
    // Induct on the header phis. All entering lanes select the initial
    // operands. On later visits all remaining lanes select the same back
    // edge. Check both sets of operands, including dependencies between phis.
    let mut counter = false;
    let mut seen = vec![false; defs.len()];
    let mut pending = vec![cond];
    while let Some(id) = pending.pop() {
        if std::mem::replace(&mut seen[id], true)
            || matches!(ir.values[id].data, Data::Zero | Data::Bits(_))
        {
            continue;
        }
        let Some((b, i)) = defs[id] else { return false };
        match &i.op {
            Op::Phi(_) if b == header => counter = true,
            Op::Compare {
                predicate: 32..=41, ..
            }
            | Op::Binary { code: 0, .. } => (),
            // Checked handles and constant buffer words are immutable for
            // this dispatch. Follow all arguments, including descriptor and
            // word indices. Never treat arbitrary buffer contents as uniform.
            Op::Dx {
                opcode: 57 | 59 | 216..=218,
                ..
            }
            | Op::Extract(_) => (),
            _ => return false,
        }
        pending.extend(&i.args);
    }
    counter
}
